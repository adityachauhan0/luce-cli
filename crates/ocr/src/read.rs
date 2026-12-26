//! The two models, run in turn over a page.

use std::path::Path;

use luce_ingest::PdfFile;
use luce_ingest::layout::{Line, Origin, Rect, Sheet, reading_order, split_line};
use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;

use crate::detect::{self, LineBox};
use crate::model::{self, read_dictionary};
use crate::recognize::{HEIGHT, decode, sample_strip, strip_width};
use crate::{OcrError, Result};

/// A page is drawn at this many pixels an inch to be read.
pub const DPI: f32 = 200.;
/// The detector sees the page with its long side at most this, in a multiple of 32.
const DETECT_SIDE: usize = 1280;
/// Lines read at once. They're padded to the widest, so similar ones go together.
const BATCH: usize = 6;
/// Text the recogniser is less sure of than this is dropped.
const LEAST_CONFIDENCE: f32 = 0.5;
/// Threads for each model. Reading runs behind everything else, which shouldn't feel it.
const THREADS: usize = 4;
/// Pieces of a line this close, in line heights, are one line.
const JOIN_GAP: f32 = 2.5;

/// The models, loaded. Keep one for a whole book: loading takes a moment.
pub struct Reader {
    detector: Session,
    recogniser: Session,
    dictionary: Vec<String>,
}

fn session(environment: &Environment, path: &Path) -> Result<Session> {
    let builder = Session::builder(environment)?;
    let mut builder = builder
        // Any level of graph optimisation turns the recogniser's output to noise in this build of
        // ONNX Runtime, though the same model and level read fine in its Python package.
        .with_optimization_level(GraphOptimizationLevel::Disable)
        .map_err(|error| OcrError::Model(error.to_string()))?
        .with_intra_threads(THREADS)
        .map_err(|error| OcrError::Model(error.to_string()))?
        // Spinning threads fight whatever else the machine is doing.
        .with_intra_op_spinning(false)
        .map_err(|error| OcrError::Model(error.to_string()))?;
    Ok(builder.commit_from_file(path)?)
}

/// ONNX Runtime allows one environment in a process, shared with `luce-ingest`.
fn environment() -> Result<&'static Environment> {
    Ok(luce_ingest::ort_environment()?)
}

impl Reader {
    /// Loads the models from `<root>/ocr/`.
    pub fn load(root: &Path) -> Result<Self> {
        let folder = model::folder(root);
        let yml = std::fs::read_to_string(folder.join("rec.yml"))
            .map_err(|error| OcrError::Model(error.to_string()))?;
        let environment = environment()?;
        Ok(Self {
            detector: session(environment, &folder.join("det.onnx"))?,
            recogniser: session(environment, &folder.join("rec.onnx"))?,
            dictionary: read_dictionary(&yml),
        })
    }

    /// The probability map of a page, shrunk to what the detector takes.
    fn find_lines(&mut self, rgb: &[u8], width: usize, height: usize) -> Result<Vec<LineBox>> {
        let scale = (DETECT_SIDE as f32 / width.max(height) as f32).min(1.);
        let round = |side: usize| (((side as f32 * scale) / 32.).round() as usize * 32).max(32);
        let (w, h) = (round(width), round(height));
        let input = detector_input(rgb, width, height, w, h);
        let tensor = Tensor::from_array(([1_usize, 3, h, w], input))?;
        let outputs = self.detector.run(ort::inputs![tensor])?;
        let (shape, map) = outputs[0].try_extract_tensor::<f32>()?;
        let (mh, mw) = (shape[2] as usize, shape[3] as usize);
        let found = detect::boxes(map, mw, mh);
        let (sx, sy) = (width as f32 / mw as f32, height as f32 / mh as f32);
        let found: Vec<LineBox> = found.iter().map(|line| line.scaled(sx, sy)).collect();
        Ok(detect::trim_to_neighbours(found))
    }

    /// Reads lines from their boxes. Each answer is the text and how sure the model is.
    fn read_lines(
        &mut self,
        rgb: &[u8],
        width: usize,
        height: usize,
        lines: &[LineBox],
    ) -> Result<Vec<(String, f32)>> {
        let mut order: Vec<usize> = (0..lines.len()).collect();
        order.sort_by_key(|index| strip_width(&lines[*index]));
        let mut answers = vec![(String::new(), 0.); lines.len()];
        for batch in order.chunks(BATCH) {
            let row = batch
                .iter()
                .map(|index| strip_width(&lines[*index]))
                .max()
                .unwrap_or(0);
            let size = 3 * HEIGHT * row;
            let mut input = vec![0_f32; size * batch.len()];
            for (slot, index) in batch.iter().enumerate() {
                let line = &lines[*index];
                let strip = strip_width(line);
                sample_strip(
                    rgb,
                    width,
                    height,
                    line,
                    strip,
                    row,
                    &mut input[slot * size..(slot + 1) * size],
                );
            }
            let tensor = Tensor::from_array(([batch.len(), 3, HEIGHT, row], input))?;
            let outputs = self.recogniser.run(ort::inputs![tensor])?;
            let (shape, values) = outputs[0].try_extract_tensor::<f32>()?;
            let (steps, classes) = (shape[1] as usize, shape[2] as usize);
            for (slot, index) in batch.iter().enumerate() {
                let one = &values[slot * steps * classes..(slot + 1) * steps * classes];
                answers[*index] = decode(one, classes, &self.dictionary);
            }
        }
        Ok(answers)
    }

    /// Reads a page's picture: lines of words in reading order, in the picture's pixels.
    pub fn read(&mut self, rgb: &[u8], width: usize, height: usize) -> Result<Vec<Line>> {
        let boxes = self.find_lines(rgb, width, height)?;
        let answers = self.read_lines(rgb, width, height, &boxes)?;
        let read: Vec<(LineBox, String)> = boxes
            .into_iter()
            .zip(answers)
            .filter(|(_, (text, confidence))| {
                !text.trim().is_empty() && *confidence >= LEAST_CONFIDENCE
            })
            .map(|(line, (text, _))| (line, text.trim().to_owned()))
            .collect();
        let level: Vec<Rect> = read.iter().map(|(line, _)| outer_rect(line)).collect();
        let order = reading_order(&level);
        let mut lines: Vec<(Line, Rect)> = Vec::with_capacity(order.len());
        for index in order {
            let (found, text) = &read[index];
            let words = words_of(found, text);
            match lines.last_mut() {
                // The detector can cut a line at a wide space.
                Some((last, rect)) if same_line(rect, &level[index]) => {
                    last.words.extend(words);
                    *rect = rect.union(&level[index]);
                }
                _ => lines.push((Line { words }, level[index])),
            }
        }
        Ok(lines.into_iter().map(|(line, _)| line).collect())
    }
}

fn same_line(a: &Rect, b: &Rect) -> bool {
    let overlap = a.y1.min(b.y1) - a.y0.max(b.y0);
    let height = a.height().min(b.height());
    overlap > height * 0.6 && b.x0 >= a.x1 - height && b.x0 - a.x1 < height * JOIN_GAP
}

/// The level box around a leaning one.
fn outer_rect(line: &LineBox) -> Rect {
    let corners = [
        line.at(0., -line.height / 2.),
        line.at(line.width, -line.height / 2.),
        line.at(0., line.height / 2.),
        line.at(line.width, line.height / 2.),
    ];
    corners.iter().fold(
        Rect {
            x0: f32::MAX,
            y0: f32::MAX,
            x1: f32::MIN,
            y1: f32::MIN,
        },
        |rect, (x, y)| Rect {
            x0: rect.x0.min(*x),
            y0: rect.y0.min(*y),
            x1: rect.x1.max(*x),
            y1: rect.y1.max(*y),
        },
    )
}

/// A line's words, laid along its own slope.
fn words_of(line: &LineBox, text: &str) -> Vec<luce_ingest::layout::Word> {
    let level = Rect {
        x0: 0.,
        y0: 0.,
        x1: line.width,
        y1: line.height,
    };
    let mut words = split_line(text, level);
    for word in &mut words {
        let piece = LineBox {
            cx: line.at((word.rect.x0 + word.rect.x1) / 2., 0.).0,
            cy: line.at((word.rect.x0 + word.rect.x1) / 2., 0.).1,
            width: word.rect.width(),
            ..*line
        };
        word.rect = outer_rect(&piece);
    }
    words
}

/// Shrinks a page to the detector's size and lays it out as planes of blue, green and red.
fn detector_input(rgb: &[u8], width: usize, height: usize, w: usize, h: usize) -> Vec<f32> {
    const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const SPREAD: [f32; 3] = [0.229, 0.224, 0.225];
    let mut out = vec![0_f32; 3 * w * h];
    let plane = w * h;
    let (sx, sy) = (width as f32 / w as f32, height as f32 / h as f32);
    for y in 0..h {
        // A box filter, so thin strokes survive shrinking.
        let (top, bottom) = (
            (y as f32 * sy) as usize,
            (((y + 1) as f32 * sy) as usize).min(height),
        );
        let bottom = bottom.max(top + 1).min(height);
        for x in 0..w {
            let (left, right) = (
                (x as f32 * sx) as usize,
                (((x + 1) as f32 * sx) as usize).min(width),
            );
            let right = right.max(left + 1).min(width);
            let mut sums = [0_u32; 3];
            for row in top..bottom {
                for column in left..right {
                    let at = (row * width + column) * 3;
                    sums[0] += u32::from(rgb[at + 2]);
                    sums[1] += u32::from(rgb[at + 1]);
                    sums[2] += u32::from(rgb[at]);
                }
            }
            let count = ((bottom - top) * (right - left)) as f32;
            for channel in 0..3 {
                let value = sums[channel] as f32 / count / 255.;
                out[channel * plane + y * w + x] = (value - MEAN[channel]) / SPREAD[channel];
            }
        }
    }
    out
}

/// Draws a page at the reading resolution and reads it. Word boxes come back in points.
pub fn read_sheet(reader: &mut Reader, file: &PdfFile, page: usize) -> Result<Sheet> {
    let (width, height) = file.size(page);
    let scale = DPI / 72.;
    let (w, h) = (
        (width * scale).round() as u32,
        (height * scale).round() as u32,
    );
    let bitmap = file.render(page, w, h).ok_or(OcrError::Page(page))?;
    let rgb: Vec<u8> = bitmap
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|pixel| [pixel[2], pixel[1], pixel[0]])
        .collect();
    let mut lines = reader.read(&rgb, w as usize, h as usize)?;
    let (sx, sy) = (width / w as f32, height / h as f32);
    for word in lines.iter_mut().flat_map(|line| &mut line.words) {
        word.rect = Rect {
            x0: word.rect.x0 * sx,
            y0: word.rect.y0 * sy,
            x1: word.rect.x1 * sx,
            y1: word.rect.y1 * sy,
        };
    }
    Ok(Sheet {
        width,
        height,
        origin: Origin::Ocr,
        lines,
    })
}
