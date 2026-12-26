//! What to tell Luce about a page that changed here, and how two changed copies become one.
//! Both look only at the blocks: no list of key presses is kept, so nothing can drift.

use std::collections::{HashMap, HashSet};

use luce_api::{Block, Edit};
use serde_json::{Map, Value};

type Siblings<'a> = HashMap<Option<&'a str>, Vec<&'a Block>>;

fn siblings(blocks: &[Block]) -> Siblings<'_> {
    let mut out: Siblings = HashMap::new();
    for block in blocks {
        out.entry(block.parent.as_deref()).or_default().push(block);
    }
    out
}

/// The edits that turn `old` into `new`.
pub fn edits(old: &[Block], new: &[Block]) -> Vec<Edit> {
    let was: HashMap<&str, &Block> = old.iter().map(|block| (block.id.as_str(), block)).collect();
    let kept: HashSet<&str> = new.iter().map(|block| block.id.as_str()).collect();
    let before = siblings(old);
    let now = siblings(new);
    let mut out = Vec::new();

    // From the top down, so a new holder is there before what goes in it.
    let mut done: HashSet<Option<&str>> = HashSet::new();
    for parent in std::iter::once(None).chain(new.iter().map(|block| Some(block.id.as_str()))) {
        let Some(children) = now.get(&parent) else {
            continue;
        };
        if !done.insert(parent) {
            continue;
        }
        let place: HashMap<&str, usize> = before
            .get(&parent)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(at, block)| (block.id.as_str(), at))
            .collect();
        let still = still(
            &children
                .iter()
                .map(|block| place.get(block.id.as_str()).copied())
                .collect::<Vec<_>>(),
        );
        let mut after: Option<String> = None;
        for (at, block) in children.iter().enumerate() {
            match was.get(block.id.as_str()) {
                None => out.push(Edit::Insert {
                    block: (*block).clone(),
                    after: after.clone(),
                }),
                Some(_) if !still.contains(&at) => {
                    out.push(Edit::Move {
                        id: block.id.clone(),
                        parent: parent.map(String::from),
                        after: after.clone(),
                    });
                }
                _ => {}
            }
            after = Some(block.id.clone());
        }
    }
    for block in new {
        if let Some(edit) = was.get(block.id.as_str()).and_then(|old| set(old, block)) {
            out.push(edit);
        }
    }
    // Taking out a block takes what is inside it, so only the outermost are named.
    for block in old {
        let inside_gone = block
            .parent
            .as_deref()
            .is_some_and(|parent| was.contains_key(parent) && !kept.contains(parent));
        if !kept.contains(block.id.as_str()) && !inside_gone {
            out.push(Edit::Remove {
                id: block.id.clone(),
            });
        }
    }
    out
}

fn set(old: &Block, new: &Block) -> Option<Edit> {
    let mut props = Map::new();
    for (name, value) in &new.props {
        if old.props.get(name) != Some(value) {
            props.insert(name.clone(), value.clone());
        }
    }
    for name in old
        .props
        .keys()
        .filter(|name| !new.props.contains_key(*name))
    {
        props.insert(name.clone(), Value::Null);
    }
    let kind = (old.kind != new.kind).then(|| new.kind.clone());
    let text = (old.text != new.text).then(|| new.text.clone());
    (kind.is_some() || text.is_some() || !props.is_empty()).then(|| Edit::Set {
        id: new.id.clone(),
        kind,
        text,
        props,
    })
}

/// Which places keep their order: the longest rising run, so the fewest blocks move.
fn still(places: &[Option<usize>]) -> HashSet<usize> {
    let mut tails: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = vec![None; places.len()];
    for (at, place) in places.iter().enumerate() {
        let Some(place) = place else { continue };
        let spot = tails.partition_point(|tail| places[*tail] < Some(*place));
        before[at] = spot.checked_sub(1).map(|spot| tails[spot]);
        if spot == tails.len() {
            tails.push(at)
        } else {
            tails[spot] = at
        }
    }
    let mut out = HashSet::new();
    let mut next = tails.last().copied();
    while let Some(at) = next {
        out.insert(at);
        next = before[at];
    }
    out
}

/// Two copies of a page that both changed since `base`, as one. What was typed here is never
/// lost: where both changed the same words, both are kept, theirs under mine.
pub fn merge(
    base: &[Block],
    mine: &[Block],
    theirs: &[Block],
    new_id: &mut dyn FnMut() -> String,
) -> Vec<Block> {
    let by_id = |blocks: &[Block]| -> HashMap<String, Block> {
        blocks
            .iter()
            .map(|block| (block.id.clone(), block.clone()))
            .collect()
    };
    let (was, ours, others) = (by_id(base), by_id(mine), by_id(theirs));
    let mut out: Vec<Block> = Vec::new();
    for their in theirs {
        let Some(my) = ours.get(&their.id) else {
            // I took it out. It stays out unless they went on writing in it.
            let changed = was.get(&their.id).is_none_or(|was| was.text != their.text);
            if changed {
                out.push(their.clone());
            }
            continue;
        };
        let was = was.get(&their.id);
        let i_did = was
            .is_none_or(|was| was.text != my.text || was.kind != my.kind || was.props != my.props);
        let they_did = was.is_none_or(|was| was.text != their.text);
        if !i_did {
            out.push(their.clone());
            continue;
        }
        out.push(Block {
            parent: their.parent.clone(),
            ..my.clone()
        });
        if they_did && their.text != my.text && !their.text.is_empty() {
            out.push(Block {
                id: new_id(),
                ..their.clone()
            });
        }
    }
    // What I added, or went on writing after they took it out, goes after what it stood after.
    for (at, my) in mine.iter().enumerate() {
        if others.contains_key(&my.id) || was.get(&my.id).is_some_and(|was| was.text == my.text) {
            continue;
        }
        let spot = mine[..at]
            .iter()
            .rev()
            .find_map(|before| out.iter().position(|block| block.id == before.id));
        out.insert(spot.map_or(0, |spot| spot + 1), my.clone());
    }
    tidy(out)
}

/// Blocks in order, each right after its holder; one whose holder is gone goes to the top level.
pub fn tidy(mut blocks: Vec<Block>) -> Vec<Block> {
    let known: HashSet<String> = blocks.iter().map(|block| block.id.clone()).collect();
    for block in &mut blocks {
        if block
            .parent
            .as_ref()
            .is_some_and(|parent| !known.contains(parent))
        {
            block.parent = None;
        }
    }
    let mut inside: HashMap<Option<String>, Vec<Block>> = HashMap::new();
    for block in blocks {
        inside.entry(block.parent.clone()).or_default().push(block);
    }
    let mut out = Vec::new();
    let mut next = inside.remove(&None).unwrap_or_default();
    next.reverse();
    while let Some(block) = next.pop() {
        let mut within = inside.remove(&Some(block.id.clone())).unwrap_or_default();
        within.reverse();
        out.push(block);
        next.extend(within);
    }
    out.extend(inside.into_values().flatten().map(|block| Block {
        parent: None,
        ..block
    }));
    out
}

/// Makes `edits` to `blocks` the way the engine does.
#[cfg(any(test, feature = "fake"))]
pub fn apply(
    blocks: &mut Vec<Block>,
    edits: Vec<Edit>,
    new_id: &mut dyn FnMut() -> String,
) -> Result<Vec<String>, String> {
    let mut ids = Vec::new();
    let find = |blocks: &[Block], id: &str| {
        blocks
            .iter()
            .position(|block| block.id == id)
            .ok_or(format!("There is no block {id}."))
    };
    fn spot(blocks: &[Block], parent: Option<&str>, after: Option<&str>) -> Result<usize, String> {
        match after {
            Some(after) => blocks
                .iter()
                .position(|block| block.id == after)
                .map(|at| at + 1)
                .ok_or(format!("There is no block {after}.")),
            None => Ok(parent
                .and_then(|parent| blocks.iter().position(|block| block.id == parent))
                .map_or(0, |at| at + 1)),
        }
    }
    for edit in edits {
        match edit {
            Edit::Insert { mut block, after } => {
                if block.id.is_empty() {
                    block.id = new_id();
                }
                if find(blocks, &block.id).is_ok() {
                    return Err(format!("There already is a block {}.", block.id));
                }
                if let Some(parent) = &block.parent {
                    find(blocks, parent)?;
                }
                ids.push(block.id.clone());
                let at = spot(blocks, block.parent.as_deref(), after.as_deref())?;
                blocks.insert(at, block);
            }
            Edit::Set {
                id,
                kind,
                text,
                props,
            } => {
                let at = find(blocks, &id)?;
                let block = &mut blocks[at];
                block.kind = kind.unwrap_or(std::mem::take(&mut block.kind));
                block.text = text.unwrap_or(std::mem::take(&mut block.text));
                for (name, value) in props {
                    if value.is_null() {
                        drop(block.props.remove(&name))
                    } else {
                        drop(block.props.insert(name, value))
                    }
                }
            }
            Edit::Move { id, parent, after } => {
                let mut block = blocks.remove(find(blocks, &id)?);
                block.parent = parent;
                let at = spot(blocks, block.parent.as_deref(), after.as_deref())?;
                blocks.insert(at, block);
            }
            Edit::Remove { id } => {
                find(blocks, &id)?;
                let mut gone = HashSet::from([id]);
                *blocks = tidy(std::mem::take(blocks));
                blocks.retain(|block| {
                    let go = gone.contains(&block.id)
                        || block
                            .parent
                            .as_ref()
                            .is_some_and(|parent| gone.contains(parent));
                    if go {
                        gone.insert(block.id.clone());
                    }
                    !go
                });
            }
        }
        *blocks = tidy(std::mem::take(blocks));
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(spec: &str) -> Vec<Block> {
        // "a b(c d) e": letters are blocks, brackets hold children.
        let mut out: Vec<Block> = Vec::new();
        let mut up: Vec<String> = Vec::new();
        for c in spec.chars() {
            match c {
                '(' => up.push(out.last().unwrap().id.clone()),
                ')' => drop(up.pop()),
                ' ' => {}
                c => out.push(Block {
                    id: c.to_string(),
                    kind: "paragraph".into(),
                    text: c.to_string(),
                    parent: up.last().cloned(),
                    ..Default::default()
                }),
            }
        }
        out
    }

    fn check(old: &str, new: &str) -> usize {
        let (from, to) = (page(old), page(new));
        let edits = edits(&from, &to);
        let mut got = from;
        let count = edits.len();
        apply(&mut got, edits, &mut || unreachable!())
            .unwrap_or_else(|error| panic!("{old} -> {new}: {error}"));
        assert_eq!(got, to, "{old} -> {new}");
        count
    }

    #[test]
    fn edits_make_the_new_page() {
        assert_eq!(check("abc", "abc"), 0);
        assert_eq!(check("abcd", "bcda"), 1);
        assert_eq!(check("abc", "axbyc"), 2);
        assert_eq!(check("a(bc)d", "d"), 1);
        check("a(bc)d", "bd");
        check("a(bc)d", "x(c)d(y(b))");
        check("abc", "c(b(a))");
        check("c(b(a))", "a(b(c))");
        check("", "a(b)c");
        check("a(b)c", "");
    }

    #[test]
    fn many_shuffles_all_arrive() {
        // A small fixed generator: the same pages every run.
        let mut seed = 7u32;
        let mut roll = move |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % n
        };
        let mut random = || {
            let mut left: Vec<char> = "abcdefgh".chars().collect();
            let mut out: Vec<Block> = Vec::new();
            for _ in 0..roll(8) {
                let c = left.remove(roll(left.len() as u32) as usize);
                let parent = if out.is_empty() || roll(2) == 0 {
                    None
                } else {
                    Some(out[roll(out.len() as u32) as usize].id.clone())
                };
                out.push(Block {
                    id: c.into(),
                    kind: "paragraph".into(),
                    text: roll(3).to_string(),
                    parent,
                    ..Default::default()
                });
            }
            tidy(out)
        };
        for _ in 0..3000 {
            let (from, to) = (random(), random());
            let mut got = from.clone();
            apply(&mut got, edits(&from, &to), &mut || unreachable!())
                .unwrap_or_else(|error| panic!("{from:?}\n{to:?}\n{error}"));
            assert_eq!(got, to);
        }
    }

    #[test]
    fn both_sides_words_are_kept() {
        let base = page("abc");
        let mut mine = page("abxc");
        mine[1].text = "mine".into();
        mine[2].text = "new here".into();
        let mut theirs = page("aybc");
        theirs[2].text = "theirs".into();
        theirs[3].text = "their c".into();
        let mut n = 0;
        let got = merge(&base, &mine, &theirs, &mut || {
            n += 1;
            format!("n{n}")
        });
        let texts: Vec<&str> = got.iter().map(|block| block.text.as_str()).collect();
        assert_eq!(texts, ["a", "y", "mine", "new here", "theirs", "their c"]);
    }

    #[test]
    fn a_block_i_wrote_in_outlives_their_delete() {
        let base = page("ab");
        let mut mine = base.clone();
        mine[1].text = "still writing".into();
        let got = merge(&base, &mine, &page("a"), &mut String::new);
        assert_eq!(got[1].text, "still writing");
        let got = merge(&base, &page("a"), &base, &mut String::new);
        assert_eq!(got.len(), 1);
    }
}
