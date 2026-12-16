//! The conflict resolver's model (`useConflictGrid.ts` in the Vue app): per conflict region a
//! `Pick` of which lines of ours and theirs to keep, in which order, or a custom text (an AI
//! answer or a hand edit), and how that becomes the core's `conflict::Resolution`.
//! OWNER: core agent.
use gitnoob_core::conflict::{Block, ConflictFile, Resolution};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub ours: Vec<bool>,
    pub theirs: Vec<bool>,
    pub ours_first: bool,
    pub custom: Option<Vec<String>>,
    /// Somebody (or the trivial rule) decided this one.
    pub touched: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stance {
    Ours,
    Theirs,
    Both,
    Dropped,
    Mixed,
    Edited,
}

/// One conflict region of the file, as the view needs it.
#[derive(Clone, Debug)]
pub struct Region {
    pub index: usize,
    pub ours: Vec<String>,
    pub base: Vec<String>,
    pub theirs: Vec<String>,
    pub has_base: bool,
    pub ours_label: String,
    pub theirs_label: String,
    pub trivial: Option<String>,
}

pub fn regions(file: &ConflictFile) -> Vec<Region> {
    file.blocks
        .iter()
        .filter_map(|b| match b {
            Block::Conflict { index, ours, base, theirs, has_base, ours_label, theirs_label, trivial } => Some(Region {
                index: *index,
                ours: ours.clone(),
                base: base.clone(),
                theirs: theirs.clone(),
                has_base: *has_base,
                ours_label: ours_label.clone(),
                theirs_label: theirs_label.clone(),
                trivial: trivial.clone(),
            }),
            Block::Context { .. } => None,
        })
        .collect()
}

/// Where a region starts: a trivial one takes ours (decided); an addition on their side only
/// starts kept; otherwise ours, undecided.
pub fn fresh_pick(r: &Region) -> Pick {
    let all = |n: usize, v: bool| vec![v; n];
    if r.trivial.is_some() {
        return Pick { ours: all(r.ours.len(), true), theirs: all(r.theirs.len(), false), ours_first: true, custom: None, touched: true };
    }
    if r.ours.is_empty() {
        return Pick { ours: Vec::new(), theirs: all(r.theirs.len(), true), ours_first: true, custom: None, touched: false };
    }
    Pick { ours: all(r.ours.len(), true), theirs: all(r.theirs.len(), false), ours_first: true, custom: None, touched: false }
}

pub fn stance(p: &Pick) -> Stance {
    if p.custom.is_some() {
        return Stance::Edited;
    }
    let any_o = p.ours.iter().any(|x| *x);
    let any_t = p.theirs.iter().any(|x| *x);
    let all_o = p.ours.iter().all(|x| *x);
    let all_t = p.theirs.iter().all(|x| *x);
    if !any_o && !any_t {
        Stance::Dropped
    } else if all_o && all_t && any_o && any_t {
        Stance::Both
    } else if all_o && !any_t && any_o {
        Stance::Ours
    } else if all_t && !any_o && any_t {
        Stance::Theirs
    } else if !any_o && all_t {
        Stance::Theirs
    } else if !any_t && all_o {
        Stance::Ours
    } else {
        Stance::Mixed
    }
}

/// What the core writes for a region.
pub fn resolution(r: &Region, p: &Pick) -> Resolution {
    if let Some(custom) = &p.custom {
        return Resolution { take_ours: true, take_theirs: true, ours_first: p.ours_first, custom: Some(custom.clone()) };
    }
    match stance(p) {
        Stance::Mixed => {
            let ours: Vec<String> = r.ours.iter().zip(&p.ours).filter(|(_, k)| **k).map(|(l, _)| l.clone()).collect();
            let theirs: Vec<String> = r.theirs.iter().zip(&p.theirs).filter(|(_, k)| **k).map(|(l, _)| l.clone()).collect();
            let lines = if p.ours_first { [ours, theirs].concat() } else { [theirs, ours].concat() };
            Resolution { take_ours: true, take_theirs: true, ours_first: p.ours_first, custom: Some(lines) }
        }
        _ => Resolution {
            take_ours: !p.ours.is_empty() && p.ours.iter().all(|x| *x),
            take_theirs: !p.theirs.is_empty() && p.theirs.iter().all(|x| *x),
            ours_first: p.ours_first,
            custom: None,
        },
    }
}

/// Sets the whole region to one side (or both / neither).
pub fn set_stance(p: &mut Pick, s: Stance) {
    let (o, t) = match s {
        Stance::Ours => (true, false),
        Stance::Theirs => (false, true),
        Stance::Both => (true, true),
        _ => (false, false),
    };
    p.ours.iter_mut().for_each(|x| *x = o);
    p.theirs.iter_mut().for_each(|x| *x = t);
    p.custom = None;
    p.touched = true;
}

/// FNV-1a over the regions' text: a remembered pick is only reused for the same conflicts.
pub fn fingerprint(regions: &[Region]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for r in regions {
        for line in r.ours.iter().chain(std::iter::once(&"\u{1}".to_string())).chain(r.theirs.iter()) {
            for b in line.bytes().chain(std::iter::once(b'\n')) {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
        }
    }
    h
}

/// Picks remembered for the session, per repository, operation and file, so leaving a file
/// half-decided and coming back costs nothing.
#[derive(Default)]
pub struct Remembered {
    pub by_key: HashMap<String, (u64, Vec<Pick>)>,
}
impl gpui::Global for Remembered {}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(ours: &[&str], theirs: &[&str]) -> Region {
        Region {
            index: 0,
            ours: ours.iter().map(|s| s.to_string()).collect(),
            base: vec![],
            theirs: theirs.iter().map(|s| s.to_string()).collect(),
            has_base: false,
            ours_label: "HEAD".into(),
            theirs_label: "feature".into(),
            trivial: None,
        }
    }

    #[test]
    fn mixed_picks_become_custom_lines_in_order() {
        let r = region(&["a", "b"], &["c"]);
        let mut p = fresh_pick(&r);
        assert_eq!(stance(&p), Stance::Ours);
        p.ours[1] = false;
        p.theirs[0] = true;
        assert_eq!(stance(&p), Stance::Mixed);
        let res = resolution(&r, &p);
        assert_eq!(res.custom, Some(vec!["a".to_string(), "c".to_string()]));
        p.ours_first = false;
        assert_eq!(resolution(&r, &p).custom, Some(vec!["c".to_string(), "a".to_string()]));
    }

    #[test]
    fn whole_sides_are_flags() {
        let r = region(&["a"], &["b"]);
        let mut p = fresh_pick(&r);
        set_stance(&mut p, Stance::Both);
        let res = resolution(&r, &p);
        assert!(res.take_ours && res.take_theirs && res.custom.is_none());
        set_stance(&mut p, Stance::Dropped);
        assert_eq!(stance(&p), Stance::Dropped);
        // An addition on their side only starts kept.
        assert_eq!(stance(&fresh_pick(&region(&[], &["x"]))), Stance::Theirs);
    }
}
