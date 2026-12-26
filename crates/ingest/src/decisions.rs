//! Layer 2: Focused local ONNX DOM object classifier for web articles.
//!
//! Decomposes a candidate HTML subtree into structural DOM objects (sections, divs, lists,
//! cards, figures, footers, asides, paragraphs, link blocks), extracts 44 fast, language-agnostic
//! numerical features in a single O(N) pass, and runs a compact local ONNX classifier via `ort`
//! (`assets/models/article-decisions.onnx`, `< 1 MB`, `< 2 ms`/page on CPU) to decide Keep /
//! Reject / Categorize.
//!
//! Zero hallucination: this module never alters text inside kept blocks; it only classifies real
//! DOM nodes. Footnote targets (`id` targeted by `#href`) and major body containers are strictly
//! protected from pruning.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use scraper::{ElementRef, Html, Node};

/// Stable key for an element within an immutable parsed `Html` tree.
pub type NodeKey = usize;

/// Returns a stable key for `el` while its owning `Html` document is borrowed immutably.
#[inline]
pub fn node_key(el: ElementRef<'_>) -> NodeKey {
    std::ptr::from_ref(el.value()) as usize
}
use serde::Serialize;

/// Number of numerical features extracted per candidate DOM object.
pub const NUM_FEATURES: usize = 44;

/// Number of output decision classes.
pub const NUM_CLASSES: usize = 7;

/// Human-readable names for every feature index (shared with offline training/eval).
pub const FEATURE_NAMES: [&str; NUM_FEATURES] = [
    // Group A: Structural (0..14)
    "tag_container",
    "tag_prose",
    "tag_heading",
    "tag_list",
    "tag_chrome_sem",
    "tag_media_table",
    "tag_link",
    "tag_other",
    "dom_depth_norm",
    "rel_pos_start",
    "rel_pos_end",
    "child_count_log",
    "share_of_root_chars",
    "in_article_or_main",
    // Group B: Subtree element counts & densities (14..24)
    "heading_count_log",
    "p_count_log",
    "prose_p_count_log",
    "li_count_log",
    "img_count_log",
    "control_count_log",
    "has_table_or_pre_or_quote",
    "img_per_100_words",
    "control_per_100_chars",
    "is_standalone_link",
    // Group C: Text density, punctuation & language-agnostic ratios (24..35)
    "word_count_log",
    "char_count_log",
    "link_text_ratio",
    "link_per_100_chars",
    "avg_words_per_block",
    "sentence_punct_ratio",
    "digit_ratio",
    "metric_token_ratio",
    "short_line_ratio",
    "upper_ratio",
    "non_link_prose_chars_log",
    // Group D: Sibling structural similarity & context/metadata signals (35..44)
    "sibling_struct_sim",
    "children_struct_sim",
    "children_card_grid_signal",
    "has_inpage_target",
    "is_note_hint",
    "hint_recirc",
    "hint_bio",
    "hint_chrome",
    "hint_paywall",
];

/// Decision class for a candidate DOM object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[repr(u8)]
pub enum DecisionClass {
    /// Main article content: prose, headings, lists, quotes, tables, figures.
    KeepBody = 0,
    /// Standalone shared link / embed card inside the article body.
    KeepEmbed = 1,
    /// Footnote / endnote / bibliography target referenced by an in-page `#href`.
    KeepFootnote = 2,
    /// Recirculation / related-story card grids (e.g. Aeon "more essays").
    DropRecirc = 3,
    /// Trailing author bio / follow card (e.g. X footer).
    DropAuthorBio = 4,
    /// Navigation, tool sidebars (e.g. arXiv), engagement bars, breadcrumbs, UI nags.
    DropChrome = 5,
    /// Subscribe / sign-up / preview paywall nags.
    DropPaywallNag = 6,
}

impl DecisionClass {
    pub const ALL: [DecisionClass; NUM_CLASSES] = [
        Self::KeepBody,
        Self::KeepEmbed,
        Self::KeepFootnote,
        Self::DropRecirc,
        Self::DropAuthorBio,
        Self::DropChrome,
        Self::DropPaywallNag,
    ];

    pub fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::KeepBody,
            1 => Self::KeepEmbed,
            2 => Self::KeepFootnote,
            3 => Self::DropRecirc,
            4 => Self::DropAuthorBio,
            5 => Self::DropChrome,
            6 => Self::DropPaywallNag,
            _ => Self::KeepBody,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::KeepBody => "KeepBody",
            Self::KeepEmbed => "KeepEmbed",
            Self::KeepFootnote => "KeepFootnote",
            Self::DropRecirc => "DropRecirc",
            Self::DropAuthorBio => "DropAuthorBio",
            Self::DropChrome => "DropChrome",
            Self::DropPaywallNag => "DropPaywallNag",
        }
    }

    pub fn is_drop(self) -> bool {
        matches!(
            self,
            Self::DropRecirc | Self::DropAuthorBio | Self::DropChrome | Self::DropPaywallNag
        )
    }

    pub fn is_keep(self) -> bool {
        !self.is_drop()
    }
}

/// Extracted features and metadata for one candidate DOM object.
#[derive(Debug, Clone)]
pub struct CandidateFeatures {
    pub node_key: NodeKey,
    /// Pre-order index of this candidate within the root subtree.
    pub node_index: usize,
    pub tag: String,
    pub id_attr: String,
    pub class_attr: String,
    pub data_hint: String,
    pub href_attr: String,
    pub text_preview: String,
    pub chars: usize,
    pub words: usize,
    pub has_inpage_target: bool,
    pub share_of_root: f32,
    pub prose_p_count: usize,
    pub features: [f32; NUM_FEATURES],
}

/// Serializable training/inspection record (used by `examples/article_features.rs`).
#[derive(Debug, Clone, Serialize)]
pub struct CandidateRecord {
    pub node_index: usize,
    pub tag: String,
    pub id_attr: String,
    pub class_attr: String,
    pub data_hint: String,
    pub href_attr: String,
    pub text_preview: String,
    pub chars: usize,
    pub words: usize,
    pub has_inpage_target: bool,
    pub share_of_root: f32,
    pub prose_p_count: usize,
    pub features: Vec<f32>,
}

impl From<&CandidateFeatures> for CandidateRecord {
    fn from(c: &CandidateFeatures) -> Self {
        Self {
            node_index: c.node_index,
            tag: c.tag.clone(),
            id_attr: c.id_attr.clone(),
            class_attr: c.class_attr.clone(),
            data_hint: c.data_hint.clone(),
            href_attr: c.href_attr.clone(),
            text_preview: c.text_preview.clone(),
            chars: c.chars,
            words: c.words,
            has_inpage_target: c.has_inpage_target,
            share_of_root: c.share_of_root,
            prose_p_count: c.prose_p_count,
            features: c.features.to_vec(),
        }
    }
}

/// Classification output for a single candidate DOM object.
#[derive(Debug, Clone, Copy)]
pub struct ObjectDecision {
    pub class: DecisionClass,
    pub probabilities: [f32; NUM_CLASSES],
    pub confidence: f32,
}

/// Diagnostic summary of a `classify_subtree` call.
#[derive(Debug, Clone, Default)]
pub struct DecisionStats {
    pub candidates: usize,
    pub dropped: usize,
    pub protected: usize,
    pub class_counts: [usize; NUM_CLASSES],
    pub used_onnx: bool,
    pub inference_us: u64,
}

/// Classification results for a candidate root subtree.
#[derive(Debug, Clone, Default)]
pub struct SubtreeDecisions {
    decisions: HashMap<NodeKey, ObjectDecision>,
    dropped: HashSet<NodeKey>,
    protected: HashSet<NodeKey>,
    stats: DecisionStats,
}

impl SubtreeDecisions {
    /// Whether this DOM element should be pruned by the article extractor.
    pub fn should_drop(&self, el: ElementRef<'_>) -> bool {
        self.dropped.contains(&node_key(el))
    }

    /// Whether a node identified by its `NodeKey` should be pruned.
    pub fn should_drop_key(&self, key: NodeKey) -> bool {
        self.dropped.contains(&key)
    }

    /// Whether this DOM element is explicitly protected (footnote target or body embed card).
    pub fn is_protected(&self, el: ElementRef<'_>) -> bool {
        self.protected.contains(&node_key(el))
    }

    /// Predicted class and probabilities for a candidate node, if classified.
    pub fn decision(&self, el: ElementRef<'_>) -> Option<ObjectDecision> {
        self.decisions.get(&node_key(el)).copied()
    }

    /// Predicted class and probabilities by `NodeKey`.
    pub fn decision_by_key(&self, key: NodeKey) -> Option<ObjectDecision> {
        self.decisions.get(&key).copied()
    }

    /// Summary statistics including latency and ONNX usage.
    pub fn stats(&self) -> &DecisionStats {
        &self.stats
    }

    /// All classified nodes and their decisions.
    pub fn iter(&self) -> impl Iterator<Item = (NodeKey, ObjectDecision)> + '_ {
        self.decisions.iter().map(|(&id, &dec)| (id, dec))
    }
}

/// Minimum combined drop probability required to prune a node (favors high body recall).
const DROP_PROB_THRESHOLD: f32 = 0.72;
/// Minimum probability required to protect an element as a standalone `KeepEmbed` card.
const EMBED_PROTECT_THRESHOLD: f32 = 0.55;
/// Maximum candidate nodes classified per page (guards against pathological DOMs).
const MAX_CANDIDATES: usize = 4096;

/// Process-global ONNX Runtime environment, shared with `luce-ocr` so both crates
/// coexist cleanly in the same process.
pub fn ort_environment() -> Result<&'static Environment, ort::Error> {
    static SHARED: OnceLock<Environment> = OnceLock::new();
    if let Some(env) = SHARED.get() {
        return Ok(env);
    }
    let built = ort::init().with_name("luce").build()?;
    Ok(SHARED.get_or_init(|| built))
}

/// Resolves the path to `article-decisions.onnx`, checking:
/// 1. `LUCE_MODELS_DIR/article-decisions.onnx`
/// 2. Bundled app resources (`Contents/Resources/models/`, `Contents/Resources/assets/models/`,
///    or sibling `models/` / `assets/models/` on Linux/Windows)
/// 3. Development repo path (`assets/models/article-decisions.onnx`)
pub fn resolve_model_path() -> Option<PathBuf> {
    const MODEL_NAME: &str = "article-decisions.onnx";

    if let Ok(dir) = std::env::var("LUCE_MODELS_DIR") {
        let p = Path::new(&dir).join(MODEL_NAME);
        if p.is_file() {
            return Some(p);
        }
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        // macOS app bundle (`Contents/Resources/...`) or Linux install (`share/luce/...`).
        if let Some(contents_dir) = exe_dir.parent() {
            for rel in [
                "Resources/models",
                "Resources/assets/models",
                "share/luce/assets/models",
                "share/luce/models",
                "models",
                "assets/models",
            ] {
                let p = contents_dir.join(rel).join(MODEL_NAME);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        // Linux / Windows install: binary beside models/ or assets/models/
        for rel in ["models", "assets/models"] {
            let p = exe_dir.join(rel).join(MODEL_NAME);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    // Development / cargo test path relative to crates/ingest
    let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/models")
        .join(MODEL_NAME);
    if dev.is_file() {
        return Some(dev);
    }

    // Fallback: relative to cwd
    let cwd = Path::new("assets/models").join(MODEL_NAME);
    if cwd.is_file() {
        return Some(cwd);
    }

    None
}

/// Lazily loaded ONNX session (loaded once per process).
fn model_session() -> Option<&'static Mutex<Session>> {
    static SESSION: OnceLock<Option<Mutex<Session>>> = OnceLock::new();
    SESSION
        .get_or_init(|| {
            if std::env::var("LUCE_DECISIONS_NO_ONNX").as_deref() == Ok("1") {
                return None;
            }
            let path = resolve_model_path()?;
            let env = ort_environment().ok()?;
            let session = Session::builder(env)
                .ok()?
                .with_optimization_level(GraphOptimizationLevel::Level1)
                .ok()?
                .with_intra_threads(1)
                .ok()?
                .with_intra_op_spinning(false)
                .ok()?
                .commit_from_file(&path)
                .ok()?;
            Some(Mutex::new(session))
        })
        .as_ref()
}

/// Whether the ONNX decisions model is loaded and active.
pub fn model_loaded() -> bool {
    model_session().is_some()
}

/// Runs classification over a batch of feature vectors using the ONNX model if present,
/// otherwise falling back to the lightweight built-in heuristic classifier.
/// Returns `(decisions, used_onnx)`.
pub fn classify_features(features: &[[f32; NUM_FEATURES]]) -> (Vec<ObjectDecision>, bool) {
    if features.is_empty() {
        return (Vec::new(), false);
    }
    if let Some(session_lock) = model_session()
        && let Ok(mut session) = session_lock.lock()
        && let Ok(out) = run_onnx(&mut session, features)
    {
        return (out, true);
    }
    let out = features.iter().map(heuristic_classify).collect();
    (out, false)
}

fn run_onnx(
    session: &mut Session,
    features: &[[f32; NUM_FEATURES]],
) -> Result<Vec<ObjectDecision>, ort::Error> {
    let n = features.len();
    let mut flat = Vec::with_capacity(n * NUM_FEATURES);
    for row in features {
        flat.extend_from_slice(row);
    }
    let input = Tensor::from_array(([n, NUM_FEATURES], flat))?;
    let outputs = session.run(ort::inputs![input])?;
    let (shape, logits) = outputs[0].try_extract_tensor::<f32>()?;
    let classes = shape.last().copied().unwrap_or(NUM_CLASSES as i64) as usize;
    let mut decisions = Vec::with_capacity(n);
    for i in 0..n {
        let row = &logits[i * classes..(i + 1) * classes];
        let probs = softmax_7(row);
        let (best_idx, best_prob) = argmax(&probs);
        decisions.push(ObjectDecision {
            class: DecisionClass::from_index(best_idx),
            probabilities: probs,
            confidence: best_prob,
        });
    }
    Ok(decisions)
}

fn softmax_7(logits: &[f32]) -> [f32; NUM_CLASSES] {
    let mut probs = [0.0_f32; NUM_CLASSES];
    let len = logits.len().min(NUM_CLASSES);
    if len == 0 {
        probs[0] = 1.0;
        return probs;
    }
    let max_v = logits[..len]
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.0_f32;
    for i in 0..len {
        let e = (logits[i] - max_v).exp();
        probs[i] = e;
        sum += e;
    }
    if sum > 0.0 {
        for p in &mut probs[..len] {
            *p /= sum;
        }
    } else {
        probs[0] = 1.0;
    }
    probs
}

fn argmax(probs: &[f32; NUM_CLASSES]) -> (usize, f32) {
    let mut best_i = 0;
    let mut best_p = probs[0];
    for (i, &p) in probs.iter().enumerate().skip(1) {
        if p > best_p {
            best_p = p;
            best_i = i;
        }
    }
    (best_i, best_p)
}

/// Clean fallback heuristic used only when `article-decisions.onnx` is absent.
fn heuristic_classify(f: &[f32; NUM_FEATURES]) -> ObjectDecision {
    let tag_chrome_sem = f[4];
    let rel_pos_start = f[9];
    let rel_pos_end = f[10];
    let share_of_root = f[12];
    let prose_p_log = f[16];
    let control_log = f[19];
    let is_standalone_link = f[23];
    let link_ratio = f[26];
    let metric_ratio = f[31];
    let sibling_sim = f[35];
    let card_grid = f[37];
    let has_target = f[38];
    let is_note_hint = f[39];
    let hint_recirc = f[40];
    let hint_bio = f[41];
    let hint_chrome = f[42];
    let hint_paywall = f[43];

    let mut logits = [0.6_f32, -1.5, -2.0, -1.5, -1.5, -1.2, -1.8];

    if has_target > 0.5 || is_note_hint > 0.5 {
        logits[DecisionClass::KeepFootnote as usize] += 4.5;
    }
    if is_standalone_link > 0.5 && rel_pos_start > 0.08 && rel_pos_end > 0.03 && sibling_sim < 0.4 {
        logits[DecisionClass::KeepEmbed as usize] += 2.6;
    }
    if (card_grid > 0.45 || (sibling_sim > 0.65 && link_ratio > 0.7 && rel_pos_start > 0.72))
        && share_of_root < 0.35
    {
        logits[DecisionClass::DropRecirc as usize] += 3.0 + hint_recirc * 1.5;
    }
    if hint_recirc > 0.5 && link_ratio > 0.5 && prose_p_log < 0.25 && rel_pos_start > 0.7 {
        logits[DecisionClass::DropRecirc as usize] += 2.2;
    }
    if hint_bio > 0.5 && rel_pos_start > 0.75 && share_of_root < 0.15 {
        logits[DecisionClass::DropAuthorBio as usize] += 2.8;
    }
    if (tag_chrome_sem > 0.5
        || control_log > 0.35
        || (metric_ratio > 0.25 && link_ratio > 0.4)
        || hint_chrome > 0.5)
        && prose_p_log < 0.25
        && share_of_root < 0.35
    {
        logits[DecisionClass::DropChrome as usize] += 2.4;
    }
    if hint_paywall > 0.5 && prose_p_log < 0.2 && share_of_root < 0.25 {
        logits[DecisionClass::DropPaywallNag as usize] += 2.8;
    }

    let probs = softmax_7(&logits);
    let (idx, conf) = argmax(&probs);
    ObjectDecision {
        class: DecisionClass::from_index(idx),
        probabilities: probs,
        confidence: conf,
    }
}

/// Decomposes `root`, extracts features, runs the ONNX decisions model, and returns
/// per-node keep/drop decisions with strict safety guardrails (footnote protection,
/// body protection, embed protection).
pub fn classify_subtree(root: ElementRef<'_>, targets: &HashSet<String>) -> SubtreeDecisions {
    let started = Instant::now();
    let candidates = extract_candidates(root, targets);
    if candidates.is_empty() {
        return SubtreeDecisions::default();
    }

    let feature_rows: Vec<[f32; NUM_FEATURES]> = candidates.iter().map(|c| c.features).collect();
    let (preds, used_onnx) = classify_features(&feature_rows);

    let mut decisions = HashMap::with_capacity(candidates.len());
    let mut dropped = HashSet::new();
    let mut protected = HashSet::new();
    let mut class_counts = [0usize; NUM_CLASSES];

    for (cand, mut pred) in candidates.into_iter().zip(preds) {
        // Hard invariant 1: never drop a footnote target referenced by an in-page `#href`.
        if cand.has_inpage_target {
            if pred.class.is_drop() {
                pred.class = DecisionClass::KeepFootnote;
            }
            protected.insert(cand.node_key);
        }

        // Hard invariant 2: never drop a major body container holding >= 45% of root text
        // and real prose paragraphs (prevents catastrophic false positives like Conde Nast's
        // `.paywall` wrapper on New Yorker).
        let is_major_body = cand.share_of_root >= 0.45 && cand.prose_p_count >= 2;

        // Hard invariant 3: never drop a pure image-only element (`chars == 0 && img > 0`, zero
        // link text, not in a repeating card row) on its own — article illustrations & lightbox
        // photos stay unless an ancestor recirc/chrome container is dropped.
        let is_pure_figure = cand.chars == 0
            && cand.features[18] > 0.0
            && cand.features[26] == 0.0
            && cand.features[35] < 0.5;

        // Protect standalone body embed cards from `is_link_list`.
        if pred.class == DecisionClass::KeepEmbed
            && pred.probabilities[DecisionClass::KeepEmbed as usize] >= EMBED_PROTECT_THRESHOLD
        {
            protected.insert(cand.node_key);
        }

        let drop_prob: f32 = pred.probabilities[DecisionClass::DropRecirc as usize]
            + pred.probabilities[DecisionClass::DropAuthorBio as usize]
            + pred.probabilities[DecisionClass::DropChrome as usize]
            + pred.probabilities[DecisionClass::DropPaywallNag as usize];

        if !cand.has_inpage_target
            && !is_major_body
            && !is_pure_figure
            && pred.class.is_drop()
            && drop_prob >= DROP_PROB_THRESHOLD
        {
            dropped.insert(cand.node_key);
        }

        class_counts[pred.class as usize] += 1;
        decisions.insert(cand.node_key, pred);
    }

    let stats = DecisionStats {
        candidates: decisions.len(),
        dropped: dropped.len(),
        protected: protected.len(),
        class_counts,
        used_onnx,
        inference_us: started.elapsed().as_micros() as u64,
    };

    SubtreeDecisions {
        decisions,
        dropped,
        protected,
        stats,
    }
}

/// Convenience helper for classifying a whole parsed `Html` document's `<body>`.
pub fn classify_document(document: &Html, targets: &HashSet<String>) -> SubtreeDecisions {
    let body = crate::html::body(document);
    classify_subtree(body, targets)
}

// ---------------------------------------------------------------------------
// Single-pass O(N) DOM Object Decomposer & Feature Extractor
// ---------------------------------------------------------------------------

#[derive(Default, Clone)]
struct NodeStats {
    chars: usize,
    words: usize,
    link_chars: usize,
    link_count: usize,
    p_count: usize,
    prose_p_count: usize,
    heading_count: usize,
    li_count: usize,
    img_count: usize,
    control_count: usize,
    table_count: usize,
    pre_count: usize,
    blockquote_count: usize,
    punct_count: usize,
    digit_chars: usize,
    alpha_chars: usize,
    upper_chars: usize,
    metric_tokens: usize,
    text_chunks: usize,
    short_chunks: usize,
    has_target: bool,
    char_start: usize,
    char_end: usize,
    direct_children: usize,
    /// Compact structural signature for sibling similarity comparison.
    struct_sig: u64,
    /// Fraction of direct element children sharing the modal signature (when >= 3 children).
    children_sim: f32,
    /// Number of direct children that contain a link or image.
    children_with_link_or_img: usize,
}

const SKIP_SUBTREE_TAGS: &[&str] = &["script", "style", "noscript", "template", "head", "svg"];

const BLOCK_CANDIDATE_TAGS: &[&str] = &[
    "section",
    "div",
    "article",
    "main",
    "aside",
    "footer",
    "header",
    "nav",
    "ul",
    "ol",
    "dl",
    "figure",
    "figcaption",
    "blockquote",
    "table",
    "form",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "li",
    "pre",
    "details",
    "address",
    "fieldset",
    "d-appendix",
    "d-footnote",
];

/// Decomposes `root` into candidate DOM objects and extracts 44 language-agnostic features each.
pub fn extract_candidates(
    root: ElementRef<'_>,
    targets: &HashSet<String>,
) -> Vec<CandidateFeatures> {
    let mut stats_map: HashMap<NodeKey, NodeStats> = HashMap::new();
    let mut cursor = 0usize;
    gather_stats(root, targets, false, &mut cursor, &mut stats_map);

    let root_key = node_key(root);
    let root_stats = stats_map.get(&root_key).cloned().unwrap_or_default();
    let root_chars = root_stats.chars.max(1);

    let mut out = Vec::new();
    let mut node_index = 0usize;
    let in_article_root = is_article_or_main(root);

    collect_candidates(
        root,
        root_key,
        0,
        in_article_root,
        false,
        root_chars,
        &stats_map,
        &mut node_index,
        &mut out,
    );
    out
}

fn is_article_or_main(el: ElementRef<'_>) -> bool {
    let name = el.value().name();
    matches!(name, "article" | "main" | "d-article")
        || el
            .value()
            .attr("role")
            .is_some_and(|r| r.eq_ignore_ascii_case("main"))
}

fn gather_stats(
    el: ElementRef<'_>,
    targets: &HashSet<String>,
    in_link: bool,
    cursor: &mut usize,
    map: &mut HashMap<NodeKey, NodeStats>,
) -> NodeStats {
    let name = el.value().name();
    if SKIP_SUBTREE_TAGS.contains(&name) {
        return NodeStats {
            char_start: *cursor,
            char_end: *cursor,
            ..Default::default()
        };
    }

    let mut st = NodeStats {
        char_start: *cursor,
        ..Default::default()
    };

    if let Some(id) = el.value().id()
        && targets.contains(id)
    {
        st.has_target = true;
    }

    let now_in_link = in_link || name == "a";
    if name == "a" && el.value().attr("href").is_some() {
        st.link_count += 1;
    }
    match name {
        "p" => st.p_count += 1,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => st.heading_count += 1,
        "li" => st.li_count += 1,
        "img" | "amp-img" | "picture" => st.img_count += 1,
        "button" | "input" | "select" | "textarea" => st.control_count += 1,
        "label"
            if el
                .value()
                .attr("class")
                .is_some_and(|c| c.contains("switch")) =>
        {
            st.control_count += 1;
        }
        "table" => st.table_count += 1,
        "pre" => st.pre_count += 1,
        "blockquote" => st.blockquote_count += 1,
        _ => {}
    }

    let mut child_sigs: Vec<u64> = Vec::new();
    let mut child_tag_hash: u64 = 0xcbf29ce484222325;

    for child in el.children() {
        match child.value() {
            Node::Text(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let t = analyze_text_chunk(trimmed);
                *cursor += t.chars;
                st.chars += t.chars;
                st.words += t.words;
                if now_in_link {
                    st.link_chars += t.chars;
                }
                st.punct_count += t.punct;
                st.digit_chars += t.digits;
                st.alpha_chars += t.alpha;
                st.upper_chars += t.upper;
                st.metric_tokens += t.metrics;
                st.text_chunks += 1;
                if t.words <= 4 {
                    st.short_chunks += 1;
                }
            }
            Node::Element(_) => {
                let Some(child_el) = ElementRef::wrap(child) else {
                    continue;
                };
                let cname = child_el.value().name();
                if SKIP_SUBTREE_TAGS.contains(&cname) {
                    continue;
                }
                let cst = gather_stats(child_el, targets, now_in_link, cursor, map);
                st.direct_children += 1;
                if cst.link_count > 0 || cst.img_count > 0 || cname == "a" {
                    st.children_with_link_or_img += 1;
                }
                child_sigs.push(cst.struct_sig);
                if child_sigs.len() <= 6 {
                    child_tag_hash = fnv_step(child_tag_hash, tag_bucket(cname) as u64);
                }

                st.chars += cst.chars;
                st.words += cst.words;
                st.link_chars += cst.link_chars;
                st.link_count += cst.link_count;
                st.p_count += cst.p_count;
                st.prose_p_count += cst.prose_p_count;
                st.heading_count += cst.heading_count;
                st.li_count += cst.li_count;
                st.img_count += cst.img_count;
                st.control_count += cst.control_count;
                st.table_count += cst.table_count;
                st.pre_count += cst.pre_count;
                st.blockquote_count += cst.blockquote_count;
                st.punct_count += cst.punct_count;
                st.digit_chars += cst.digit_chars;
                st.alpha_chars += cst.alpha_chars;
                st.upper_chars += cst.upper_chars;
                st.metric_tokens += cst.metric_tokens;
                st.text_chunks += cst.text_chunks;
                st.short_chunks += cst.short_chunks;
                st.has_target |= cst.has_target;
            }
            _ => {}
        }
    }

    // If this element itself is a `<p>` not inside a link with substantial non-link text,
    // count it as a real prose paragraph.
    if name == "p" && !in_link && st.chars.saturating_sub(st.link_chars) >= 80 {
        st.prose_p_count = st.prose_p_count.max(1);
    }

    st.char_end = *cursor;

    // Build structural signature: (tag, has_img, has_link, child_count_bucket, child_tag_hash).
    let mut sig: u64 = 0xcbf29ce484222325;
    sig = fnv_step(sig, tag_bucket(name) as u64);
    sig = fnv_step(sig, u64::from(st.img_count > 0));
    sig = fnv_step(sig, u64::from(st.link_count > 0 || now_in_link));
    sig = fnv_step(sig, (st.direct_children.min(4)) as u64);
    sig = fnv_step(sig, child_tag_hash & 0xffff);
    st.struct_sig = sig;

    if child_sigs.len() >= 3 {
        let mut counts: HashMap<u64, usize> = HashMap::new();
        for s in &child_sigs {
            *counts.entry(*s).or_insert(0) += 1;
        }
        let max_same = counts.values().copied().max().unwrap_or(0);
        if max_same >= 3 {
            st.children_sim = max_same as f32 / child_sigs.len() as f32;
        }
    }

    map.insert(node_key(el), st.clone());
    st
}

fn fnv_step(h: u64, v: u64) -> u64 {
    (h ^ v).wrapping_mul(0x100000001b3)
}

fn tag_bucket(name: &str) -> u8 {
    match name {
        "div" | "section" | "article" | "main" => 0,
        "p" | "blockquote" | "pre" | "figcaption" | "address" => 1,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => 2,
        "ul" | "ol" | "dl" | "li" => 3,
        "nav" | "aside" | "footer" | "header" | "form" | "details" | "fieldset" => 4,
        "figure" | "table" => 5,
        "a" => 6,
        _ => 7,
    }
}

struct TextChunkStats {
    chars: usize,
    words: usize,
    punct: usize,
    digits: usize,
    alpha: usize,
    upper: usize,
    metrics: usize,
}

fn analyze_text_chunk(text: &str) -> TextChunkStats {
    let mut chars = 0usize;
    let mut punct = 0usize;
    let mut digits = 0usize;
    let mut alpha = 0usize;
    let mut upper = 0usize;
    for c in text.chars() {
        chars += 1;
        if matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | '…') {
            punct += 1;
        } else if c.is_ascii_digit() {
            digits += 1;
        } else if c.is_alphabetic() {
            alpha += 1;
            if c.is_uppercase() {
                upper += 1;
            }
        }
    }
    let mut words = 0usize;
    let mut metrics = 0usize;
    for tok in text.split_whitespace() {
        words += 1;
        if is_metric_token(tok) {
            metrics += 1;
        }
    }
    // CJK text without spaces: approximate word count so ratios stay well-scaled.
    if words <= 2 && chars >= 16 {
        let cjk = text
            .chars()
            .filter(|c| matches!(*c as u32, 0x3040..=0x30FF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF))
            .count();
        if cjk * 2 >= chars {
            words = (cjk / 2).max(words);
        }
    }
    TextChunkStats {
        chars,
        words,
        punct,
        digits,
        alpha,
        upper,
        metrics,
    }
}

/// Catches engagement counters (`1.2K`, `2.5K`, `17K`, `2.9M`), reading-time tokens (`7`, `min`),
/// `@handles`, and breadcrumb separators (`→`, `•`, `›`, `»`, `|`, `/`).
fn is_metric_token(tok: &str) -> bool {
    let t = tok.trim_matches(|c: char| ".,;:()[]".contains(c));
    if t.is_empty() {
        return false;
    }
    if matches!(
        t,
        "→" | "•" | "·" | "›" | "»" | "|" | "/" | ">" | "min" | "mins" | "read"
    ) {
        return true;
    }
    if t.starts_with('@') && t.len() >= 2 && t.len() <= 32 {
        return true;
    }
    // Compact counts like `1.2K`, `17K`, `2.9M`, `2508`, `21`
    let last = t.as_bytes()[t.len() - 1];
    if matches!(last, b'K' | b'k' | b'M' | b'm' | b'B' | b'%') && t.len() >= 2 {
        let num = &t[..t.len() - 1];
        if num
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == ',')
            && num.chars().any(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    if t.len() <= 6
        && t.chars().all(|c| c.is_ascii_digit() || c == ',')
        && t.chars().any(|c| c.is_ascii_digit())
    {
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn collect_candidates(
    el: ElementRef<'_>,
    root_key: NodeKey,
    depth: usize,
    in_article: bool,
    in_link: bool,
    root_chars: usize,
    stats_map: &HashMap<NodeKey, NodeStats>,
    node_index: &mut usize,
    out: &mut Vec<CandidateFeatures>,
) {
    if out.len() >= MAX_CANDIDATES {
        return;
    }
    let name = el.value().name();
    if SKIP_SUBTREE_TAGS.contains(&name) {
        return;
    }

    let now_in_article = in_article || is_article_or_main(el);
    let now_in_link = in_link || name == "a";

    // Precompute sibling signature counts for this element's direct children.
    let mut sib_sig_counts: HashMap<u64, usize> = HashMap::new();
    let mut total_el_children = 0usize;
    let mut has_sibling_text = false;
    for child in el.children() {
        match child.value() {
            Node::Text(t) if !t.trim().is_empty() => has_sibling_text = true,
            Node::Element(_) => {
                if let Some(cel) = ElementRef::wrap(child)
                    && let Some(cst) = stats_map.get(&node_key(cel))
                {
                    total_el_children += 1;
                    *sib_sig_counts.entry(cst.struct_sig).or_insert(0) += 1;
                }
            }
            _ => {}
        }
    }

    for child in el.children() {
        if out.len() >= MAX_CANDIDATES {
            return;
        }
        let Some(child_el) = ElementRef::wrap(child) else {
            continue;
        };
        let cname = child_el.value().name();
        if SKIP_SUBTREE_TAGS.contains(&cname) {
            continue;
        }
        let child_key = node_key(child_el);
        let Some(cst) = stats_map.get(&child_key) else {
            continue;
        };

        let is_cand = is_candidate_element(
            child_el,
            cname,
            name,
            cst,
            !has_sibling_text,
            total_el_children,
        );
        if is_cand
            && child_key != root_key
            && (cst.chars > 0 || cst.img_count > 0 || cst.control_count > 0)
        {
            let same_sibs = sib_sig_counts.get(&cst.struct_sig).copied().unwrap_or(1);
            let sibling_sim = if total_el_children >= 3 && same_sibs >= 3 {
                same_sibs as f32 / total_el_children as f32
            } else {
                0.0
            };
            let idx = *node_index;
            *node_index += 1;
            out.push(build_candidate(
                child_el,
                idx,
                depth + 1,
                now_in_article,
                now_in_link,
                root_chars,
                cst,
                sibling_sim,
                !has_sibling_text,
            ));
        }

        collect_candidates(
            child_el,
            root_key,
            depth + 1,
            now_in_article,
            now_in_link,
            root_chars,
            stats_map,
            node_index,
            out,
        );
    }
}

const INLINE_TEXT_PARENTS: &[&str] = &[
    "p",
    "li",
    "td",
    "th",
    "dd",
    "dt",
    "blockquote",
    "figcaption",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "span",
    "em",
    "strong",
    "b",
    "i",
    "small",
    "sup",
    "sub",
    "cite",
    "code",
];

fn is_candidate_element(
    el: ElementRef<'_>,
    name: &str,
    parent_name: &str,
    st: &NodeStats,
    parent_has_no_inline_text: bool,
    sibling_el_count: usize,
) -> bool {
    if BLOCK_CANDIDATE_TAGS.contains(&name) {
        return true;
    }
    // Standalone `<a>` card or embed (e.g. Aeon's `<a href="/essays/..."><div>...</div></a>`,
    // X's `<a href="https://x.ai/bot/...">`, Quanta's `Add as Preferred Source`).
    // Never classify inline links inside sentences (`p`, `li`, `td`, `blockquote`, etc.) unless
    // they wrap block card children.
    if name == "a" && el.value().attr("href").is_some() {
        let wraps_block = st.direct_children > 0
            && (st.p_count > 0 || st.heading_count > 0 || (st.img_count > 0 && st.chars >= 12));
        if wraps_block {
            return true;
        }
        if INLINE_TEXT_PARENTS.contains(&parent_name) || !parent_has_no_inline_text {
            return false;
        }
        let standalone = st.chars >= 12;
        let in_card_row = sibling_el_count >= 3 && st.chars >= 15;
        return standalone || in_card_row;
    }
    // Standalone metadata `<span>` directly inside a header/div/section (e.g. Ghost's `gh-post-meta`).
    if name == "span"
        && !INLINE_TEXT_PARENTS.contains(&parent_name)
        && parent_has_no_inline_text
        && st.link_count > 0
        && st.chars >= 8
        && st.chars <= 160
    {
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn build_candidate(
    el: ElementRef<'_>,
    node_index: usize,
    depth: usize,
    in_article: bool,
    in_link: bool,
    root_chars: usize,
    st: &NodeStats,
    sibling_sim: f32,
    parent_has_no_inline_text: bool,
) -> CandidateFeatures {
    let e = el.value();
    let name = e.name();
    let id_attr = e.id().unwrap_or("").to_string();
    let class_attr = e.attr("class").unwrap_or("").to_string();
    let href_attr = e.attr("href").unwrap_or("").to_string();

    // Collect lightweight metadata attributes for context hints.
    let mut meta_buf = String::new();
    for attr in [
        e.id(),
        e.attr("class"),
        e.attr("role"),
        e.attr("aria-label"),
        e.attr("data-area"),
        e.attr("data-testid"),
        e.attr("data-engagement-action"),
        e.attr("data-article-part"),
        e.attr("epub:type"),
    ]
    .into_iter()
    .flatten()
    {
        if !meta_buf.is_empty() {
            meta_buf.push(' ');
        }
        meta_buf.push_str(attr);
    }
    // Also note key `data-*` attribute names (like `data-is-unsupported-smartarticle-summary-hidden`).
    for (k, _) in e.attrs() {
        if k.starts_with("data-") && k != "data-src" && k != "data-srcset" {
            if !meta_buf.is_empty() {
                meta_buf.push(' ');
            }
            meta_buf.push_str(k);
        }
    }
    let meta_lower = meta_buf.to_ascii_lowercase();
    let text_preview = preview_text(el, 160);
    let preview_lower = text_preview.to_ascii_lowercase();

    let chars = st.chars as f32;
    let words = st.words as f32;
    let eff_link_chars = if in_link || name == "a" {
        st.chars
    } else {
        st.link_chars
    };
    let link_text_ratio = if st.chars > 0 {
        (eff_link_chars as f32 / chars).min(1.0)
    } else {
        0.0
    };
    let share_of_root = (chars / root_chars as f32).min(1.0);
    let rel_pos_start = (st.char_start as f32 / root_chars as f32).min(1.0);
    let rel_pos_end = (1.0 - (st.char_end as f32 / root_chars as f32)).clamp(0.0, 1.0);

    let bucket = tag_bucket(name) as usize;
    let mut f = [0.0_f32; NUM_FEATURES];

    // Group A: Structural (0..14)
    if bucket < 8 {
        f[bucket] = 1.0;
    }
    f[8] = (depth as f32 / 12.0).min(1.5);
    f[9] = rel_pos_start;
    f[10] = rel_pos_end;
    f[11] = ((1.0 + st.direct_children as f32).ln() / 4.0).min(2.0);
    f[12] = share_of_root;
    f[13] = if in_article { 1.0 } else { 0.0 };

    // Group B: Subtree element counts & densities (14..24)
    f[14] = ((1.0 + st.heading_count as f32).ln() / 3.0).min(2.0);
    f[15] = ((1.0 + st.p_count as f32).ln() / 4.0).min(2.0);
    f[16] = ((1.0 + st.prose_p_count as f32).ln() / 4.0).min(2.0);
    f[17] = ((1.0 + st.li_count as f32).ln() / 4.0).min(2.0);
    f[18] = ((1.0 + st.img_count as f32).ln() / 3.0).min(2.0);
    f[19] = ((1.0 + st.control_count as f32).ln() / 3.0).min(2.0);
    f[20] = if st.table_count + st.pre_count + st.blockquote_count > 0 {
        1.0
    } else {
        0.0
    };
    f[21] = (st.img_count as f32 / (words / 100.0 + 1.0)).min(5.0) / 5.0;
    f[22] = (st.control_count as f32 * 100.0 / (chars + 10.0)).min(10.0) / 10.0;
    let standalone_link = (name == "a" && parent_has_no_inline_text && st.chars < 320)
        || (st.link_count == 1
            && link_text_ratio >= 0.9
            && st.chars >= 12
            && st.chars < 320
            && st.prose_p_count == 0);
    f[23] = if standalone_link { 1.0 } else { 0.0 };

    // Group C: Text density, punctuation & ratios (24..35)
    f[24] = ((1.0 + words).ln() / 8.0).min(2.0);
    f[25] = ((1.0 + chars).ln() / 10.0).min(2.0);
    f[26] = link_text_ratio;
    f[27] = (st.link_count as f32 * 100.0 / (chars + 10.0)).min(10.0) / 10.0;
    let block_units = (st.p_count + st.li_count + st.heading_count).max(1) as f32;
    f[28] = (words / block_units / 50.0).min(2.0);
    f[29] = (st.punct_count as f32 * 100.0 / (chars + 10.0)).min(10.0) / 10.0;
    f[30] = (st.digit_chars as f32 / (chars + 1.0)).min(1.0);
    f[31] = (st.metric_tokens as f32 / (words + 1.0)).min(1.0);
    f[32] = if st.text_chunks > 0 {
        (st.short_chunks as f32 / st.text_chunks as f32).min(1.0)
    } else {
        0.0
    };
    f[33] = (st.upper_chars as f32 / (st.alpha_chars as f32 + 1.0)).min(1.0);
    let non_link_chars = st.chars.saturating_sub(eff_link_chars) as f32;
    f[34] = ((1.0 + non_link_chars).ln() / 8.0).min(2.0);

    // Group D: Sibling similarity & light context hints (35..44)
    f[35] = sibling_sim;
    f[36] = st.children_sim;
    let child_link_img_share = if st.direct_children > 0 {
        st.children_with_link_or_img as f32 / st.direct_children as f32
    } else {
        0.0
    };
    f[37] =
        (st.children_sim * link_text_ratio.max(child_link_img_share * link_text_ratio)).min(1.0);
    f[38] = if st.has_target { 1.0 } else { 0.0 };
    f[39] = if is_note_hint(&meta_lower, name) {
        1.0
    } else {
        0.0
    };
    f[40] = hint_score(&meta_lower, &preview_lower, RECIRC_HINTS, RECIRC_TEXT_HINTS);
    f[41] = hint_score(&meta_lower, &preview_lower, BIO_HINTS, BIO_TEXT_HINTS);
    f[42] = hint_score(&meta_lower, &preview_lower, CHROME_HINTS, CHROME_TEXT_HINTS);
    f[43] = hint_score(
        &meta_lower,
        &preview_lower,
        PAYWALL_HINTS,
        PAYWALL_TEXT_HINTS,
    );

    CandidateFeatures {
        node_key: node_key(el),
        node_index,
        tag: name.to_string(),
        id_attr,
        class_attr: class_attr.chars().take(120).collect(),
        data_hint: meta_buf.chars().take(120).collect(),
        href_attr: href_attr.chars().take(120).collect(),
        text_preview,
        chars: st.chars,
        words: st.words,
        has_inpage_target: st.has_target,
        share_of_root,
        prose_p_count: st.prose_p_count,
        features: f,
    }
}

fn preview_text(el: ElementRef<'_>, limit: usize) -> String {
    let mut out = String::new();
    let mut last_ws = true;
    for chunk in el.text() {
        for c in chunk.chars() {
            if c.is_whitespace() {
                if !last_ws && !out.is_empty() {
                    out.push(' ');
                    last_ws = true;
                }
            } else {
                out.push(c);
                last_ws = false;
                if out.chars().count() >= limit {
                    return out.trim().to_string();
                }
            }
        }
    }
    out.trim().to_string()
}

fn is_note_hint(meta: &str, tag: &str) -> bool {
    matches!(tag, "d-footnote" | "d-appendix")
        || [
            "footnote",
            "endnote",
            "cite_note",
            "references",
            "reflist",
            "biblio",
            "ltx_bib",
        ]
        .iter()
        .any(|w| meta.contains(w))
}

const RECIRC_HINTS: &[&str] = &[
    "related",
    "recirc",
    "more-stories",
    "more-essays",
    "next-post",
    "next-article",
    "read-next",
    "recommended",
    "most-popular",
    "trending",
    "group/card",
    "grid-cols",
    "story-card",
    "article-card",
];
const RECIRC_TEXT_HINTS: &[&str] = &[
    "next article",
    "more essays",
    "related stories",
    "related articles",
    "read next",
    "most read",
    "recommended",
];

const BIO_HINTS: &[&str] = &[
    "author-bio",
    "author_bio",
    "author-card",
    "byline",
    "x-avatar",
    "follow",
    "profile",
];
const BIO_TEXT_HINTS: &[&str] = &[
    "follow",
    "about the author",
    "is a senior",
    "is a writer",
    "is a journalist",
    "is a professor",
];

const CHROME_HINTS: &[&str] = &[
    "nav",
    "menu",
    "sidebar",
    "share",
    "social",
    "crumb",
    "post-meta",
    "extra-services",
    "lab-row",
    "lab-toggle",
    "lab-name",
    "labs",
    "engagement",
    "preferred-sources",
    "smartarticle",
    "feedback",
    "toolbar",
    "audio-player",
    "listen",
    "pagination",
    "breadcrumb",
    "dateline",
    "cta",
    "toggle",
];
const CHROME_TEXT_HINTS: &[&str] = &[
    "listen to this",
    "minute listen",
    "min read",
    "preferred source",
    "bevorzugen",
    "zusammenfassung",
    "hilfreich",
    "aufklappen",
    "bibliographic explorer",
    "arxivlabs",
    "toggle",
    "copy link",
    "share",
];

const PAYWALL_HINTS: &[&str] = &[
    "subscribe",
    "newsletter",
    "signup",
    "sign-up",
    "paywall-nag",
    "regwall",
    "membership",
    "donate",
    "support-us",
    "abo",
];
const PAYWALL_TEXT_HINTS: &[&str] = &[
    "subscribe",
    "sign up",
    "newsletter",
    "already a subscriber",
    "create a free account",
    "abonnieren",
    "jetzt testen",
    "support our journalism",
];

fn hint_score(meta: &str, preview: &str, meta_words: &[&str], text_words: &[&str]) -> f32 {
    let mut hits = 0.0_f32;
    for w in meta_words {
        if meta.contains(w) {
            hits += 0.6;
        }
    }
    // Only check short text previews for text hints so long body prose never triggers them.
    if preview.len() <= 220 {
        for w in text_words {
            if preview.contains(w) {
                hits += 0.5;
            }
        }
    }
    hits.min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_article_html;

    fn long_prose(n: usize) -> String {
        let s = "Physics offered a sense of order and clarity, yet real life is wonderfully messy and full of unexpected turns that resist tidy equations. ";
        let mut out = String::new();
        for i in 0..n {
            out.push_str(&format!("<p>Paragraph {i}. {}</p>", s.repeat(2)));
        }
        out
    }

    #[test]
    fn extracts_44_bounded_features_for_candidates() {
        let html = format!(
            "<!doctype html><html><body><article><h1>Title</h1>{}<div class='cards'>\
             <a href='/1'><div><img src='a.jpg'><p>One</p></div></a>\
             <a href='/2'><div><img src='b.jpg'><p>Two</p></div></a>\
             <a href='/3'><div><img src='c.jpg'><p>Three</p></div></a>\
             </div></article></body></html>",
            long_prose(4)
        );
        let doc = Html::parse_document(&html);
        let root = crate::html::body(&doc);
        let cands = extract_candidates(root, &HashSet::new());
        assert!(!cands.is_empty());
        for c in &cands {
            assert_eq!(c.features.len(), NUM_FEATURES);
            for (i, &v) in c.features.iter().enumerate() {
                assert!(
                    v.is_finite(),
                    "feature {i} ({}) not finite: {v}",
                    FEATURE_NAMES[i]
                );
            }
        }
        // The 3 identical sibling cards should get high sibling structural similarity.
        let card = cands
            .iter()
            .find(|c| c.tag == "a" && c.href_attr == "/1")
            .expect("card");
        assert!(
            card.features[35] >= 0.99,
            "sibling_struct_sim={}",
            card.features[35]
        );
        assert!(
            card.features[26] >= 0.99,
            "link_text_ratio={}",
            card.features[26]
        );
        let grid = cands
            .iter()
            .find(|c| c.class_attr == "cards")
            .expect("grid");
        assert!(
            grid.features[36] >= 0.99,
            "children_struct_sim={}",
            grid.features[36]
        );
        assert!(
            grid.features[37] >= 0.99,
            "children_card_grid_signal={}",
            grid.features[37]
        );
    }

    #[test]
    fn footnote_targets_are_never_dropped() {
        let html = format!(
            "<!doctype html><html><body><article>{}\
             <p>A claim with a note.<a href='#fn1'>1</a></p>\
             <div class='sidebar related nav-box' id='fn1'>\
             <a href='/a'>Ref A</a> <a href='/b'>Ref B</a></div>\
             </article></body></html>",
            long_prose(5)
        );
        let doc = Html::parse_document(&html);
        let mut targets = HashSet::new();
        targets.insert("fn1".to_string());
        let decisions = classify_document(&doc, &targets);
        let parsed = parse_article_html(&html, "https://example.com/post").expect("parse");
        let text: String = parsed.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Ref A"), "footnote target dropped: {text}");
        assert!(decisions.stats().protected >= 1);
    }

    #[test]
    fn drops_tailwind_recirc_cards_like_aeon() {
        let mut cards = String::new();
        for i in 0..6 {
            cards.push_str(&format!(
                "<a href='/essays/story-{i}'><div class='flex flex-col'>\
                 <img src='/img-{i}.jpg'><p>essayPhysics</p>\
                 <p>Related essay title number {i}</p>\
                 <p>A short teaser blurb for another essay you could read next on this site.</p>\
                 <p>Author Name {i}</p></div></a>"
            ));
        }
        let html = format!(
            "<!doctype html><html><body><main><h1>Main Essay</h1>{}\
             <div class='grid grid-cols-[repeat(3,1fr)] gap-9'>{cards}</div>\
             </main></body></html>",
            long_prose(8)
        );
        let parsed = parse_article_html(&html, "https://aeon.co/essays/main").expect("parse");
        let text: String = parsed.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Paragraph 0."));
        assert!(text.contains("Paragraph 7."));
        assert!(
            !text.contains("Related essay title number 0"),
            "recirc card leaked: {text}"
        );
        assert!(
            !text.contains("Author Name 5"),
            "recirc card leaked: {text}"
        );
    }

    #[test]
    fn drops_non_english_ui_nags_like_spiegel() {
        let de_prose = "Eine Bundesrichterin in Washington hat die Pläne zum Umbau des historischen Golfplatzes vorerst gestoppt. Die Kläger hatten auf Denkmalschutz und öffentliche Nutzung verwiesen. ";
        let body: String = (0..6)
            .map(|i| format!("<p>Absatz {i}: {}</p>", de_prose.repeat(2)))
            .collect();
        let html = format!(
            "<!doctype html><html lang='de'><body><article><h1>Richterin stoppt Umbau</h1>{}\
             <div class='relative inline-block' data-area='preferred-sources'>\
             <a href='https://google.com/preferences/source?q=spiegel.de'>SPIEGEL bei Google bevorzugen</a></div>\
             <section class='rounded bg-sec2' data-is-unsupported-smartarticle-summary-hidden>\
             <button>aufklappen</button><div>Automatisch erstellt mit KI. War die Zusammenfassung hilfreich?</div>\
             <button>Ja</button><button>Nein</button></section>\
             </article></body></html>",
            body
        );
        let parsed =
            parse_article_html(&html, "https://www.spiegel.de/ausland/test").expect("parse");
        let text: String = parsed.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Absatz 0:"));
        assert!(text.contains("Absatz 5:"));
        assert!(!text.contains("bevorzugen"), "German UI nag leaked: {text}");
        assert!(
            !text.contains("Zusammenfassung hilfreich"),
            "German feedback UI leaked: {text}"
        );
    }

    #[test]
    fn drops_arxiv_tool_sidebar_and_keeps_abstract() {
        let html = format!(
            "<!doctype html><html><body><main>\
             <h1>Attention Is All You Need</h1>\
             <blockquote>Abstract: {}</blockquote>\
             <div class='extra-services'><div class='full-text'><span>Full-text links:</span>\
             <ul><li><a href='/pdf/1706.03762'>View PDF</a></li>\
             <li><a href='/html/1706.03762'>HTML</a></li>\
             <li><a href='/src/1706.03762'>TeX Source</a></li></ul></div></div>\
             <div class='labs'>\
             <div class='columns lab-row'><label class='switch'><input type='checkbox' class='lab-toggle'></label>\
             <div class='lab-name'>Bibliographic Explorer <a href='/x'>(What is the Explorer?)</a></div></div>\
             <div class='columns lab-row'><label class='switch'><input type='checkbox' class='lab-toggle'></label>\
             <div class='lab-name'>Connected Papers <a href='/y'>(What is Connected Papers?)</a></div></div>\
             <div class='columns lab-row'><label class='switch'><input type='checkbox' class='lab-toggle'></label>\
             <div class='lab-name'>Litmaps <a href='/z'>(What is Litmaps?)</a></div></div>\
             </div></main></body></html>",
            "The dominant sequence transduction models are based on complex recurrent or convolutional neural networks that include an encoder and a decoder. ".repeat(4)
        );
        let parsed = parse_article_html(&html, "https://arxiv.org/abs/1706.03762").expect("parse");
        let text: String = parsed.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("dominant sequence transduction"));
        assert!(
            !text.contains("Bibliographic Explorer"),
            "arXiv labs leaked: {text}"
        );
        assert!(!text.contains("TeX Source"), "arXiv sidebar leaked: {text}");
    }

    #[test]
    fn classifies_x_engagement_bio_and_embed_card() {
        let html = format!(
            "<!doctype html><html><body><div class='page'>\
             <h1>Automate Anything with Grok Bot</h1>\
             <div role='group' aria-label='1239 replies, 2508 reposts, 17586 likes'>\
             <div data-engagement-action='reply'><a href='/r'>1.2K</a></div>\
             <div data-engagement-action='retweet'><button>2.5K</button></div>\
             <div data-engagement-action='like'><button>17K</button></div>\
             <div data-engagement-action='bookmark'><button>32K</button></div>\
             <div data-engagement-action='views'><a href='/v'>2.9M</a></div>\
             </div>\
             <div class='x-article-body'>\
             <div data-article-body-html>{}</div>\
             <a class='rounded-2xl border px-4 py-6' href='https://x.ai/bot/rJW52lmFLtCvy2tSHcIag'>https://x.ai/bot/rJW52lmFLtCvy2tSHcIag</a>\
             <div data-article-body-html><p>Thanks for reading!</p></div>\
             </div>\
             <div class='flex items-start gap-2 author-card'>\
             <a href='/poteto'><div class='x-avatar'><img src='/avatar.jpg'></div></a>\
             <div><a href='/poteto'>lauren</a> <span>@poteto</span>\
             <p>Building bots at xAI.</p><button>Follow</button></div>\
             </div>\
             </div></body></html>",
            long_prose(6)
        );
        let doc = Html::parse_document(&html);
        let root = crate::html::body(&doc);
        let cands = extract_candidates(root, &HashSet::new());
        let decisions = classify_subtree(root, &HashSet::new());

        let eng = cands
            .iter()
            .find(|c| c.data_hint.contains("1239 replies"))
            .expect("engagement bar");
        assert!(
            decisions.should_drop_key(eng.node_key),
            "engagement bar should be dropped: {:?}",
            decisions.decision_by_key(eng.node_key)
        );

        let bio = cands
            .iter()
            .find(|c| c.class_attr.contains("author-card"))
            .expect("author bio");
        assert!(
            decisions.should_drop_key(bio.node_key),
            "author bio should be dropped: {:?}",
            decisions.decision_by_key(bio.node_key)
        );

        let embed = cands
            .iter()
            .find(|c| c.href_attr.contains("x.ai/bot"))
            .expect("embed card");
        assert!(
            !decisions.should_drop_key(embed.node_key),
            "embed card must be kept: {:?}",
            decisions.decision_by_key(embed.node_key)
        );
    }

    #[test]
    fn onnx_model_loads_and_infers_fast_when_present() {
        let Some(path) = resolve_model_path() else {
            return;
        };
        assert!(path.is_file());
        let size = std::fs::metadata(&path).expect("meta").len();
        assert!(size < 1024 * 1024, "ONNX model too large: {size} bytes");
        assert!(
            model_loaded(),
            "ONNX model present at {path:?} but failed to load"
        );

        let html = format!(
            "<!doctype html><html><body><article>{}</article></body></html>",
            long_prose(10)
        );
        let doc = Html::parse_document(&html);
        // Warm up session once, then measure inference latency.
        let _ = classify_document(&doc, &HashSet::new());
        let dec = classify_document(&doc, &HashSet::new());
        assert!(dec.stats().used_onnx, "expected ONNX inference");
        assert!(
            dec.stats().inference_us < 5_000,
            "inference took {} us (expected < 5000 us)",
            dec.stats().inference_us
        );
    }

    #[test]
    fn lightbox_figures_with_zoom_buttons_are_kept() {
        let html = format!(
            "<!doctype html><html><body><article><h1>Photo Story</h1>{}\
             <figure><div class='zoom-wrap'><button aria-label='Zoom'></button>\
             <img src='/hero.jpg' width='960' height='640'></div>\
             <figcaption>A real news photograph.</figcaption></figure>{}\
             </article></body></html>",
            long_prose(3),
            long_prose(3)
        );
        let parsed = parse_article_html(&html, "https://example.com/photo").expect("parse");
        let figs = parsed.chapters[0]
            .blocks
            .iter()
            .filter(|b| b.picture.is_some())
            .count();
        assert_eq!(figs, 1, "lightbox figure should stay");
    }
}
