//! How far two commits are apart, remembered.
//!
//! The branch list asks it for every branch and its upstream after every action, and the graph
//! asks again to mark what is not pushed yet. Each answer walks history from both commits: with
//! a hundred and fifty local branches on a repository with ninety thousand commits that was five
//! seconds, twice, for numbers that had not changed. What lies between two commits is fixed by
//! the commits themselves, so an answer is good for as long as both ids are the same.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use git2::{Oid, Repository};

/// The two commits asked about: ours, theirs.
pub type Pair = (Oid, Oid);

/// How many answers to remember before starting over.
const KEEP: usize = 20_000;

/// Fewer open questions than this are answered one by one. From here on the history is read
/// into memory once and every question is answered from that: libgit2 reads the commits again
/// for each pair, which is where the time goes.
const WORTH_READING_ALL: usize = 6;

fn known() -> &'static Mutex<HashMap<Pair, (usize, usize)>> {
    static KNOWN: OnceLock<Mutex<HashMap<Pair, (usize, usize)>>> = OnceLock::new();
    KNOWN.get_or_init(Default::default)
}

/// How many commits `pair.0` has that `pair.1` does not, and the other way round.
///
/// `None` when either commit cannot be read.
pub fn ahead_behind(repo: &Repository, pair: Pair) -> Option<(usize, usize)> {
    if pair.0 == pair.1 {
        return Some((0, 0));
    }
    // A shallow clone's history ends where the last fetch cut it off, and the next one can move
    // that: the same two commits are then a different distance apart.
    let fixed = !repo.is_shallow();
    if fixed {
        if let Some(found) = known().lock().ok().and_then(|k| k.get(&pair).copied()) {
            return Some(found);
        }
    }
    let found = repo.graph_ahead_behind(pair.0, pair.1).ok()?;
    if fixed {
        remember([(pair, found)]);
    }
    Some(found)
}

/// The commit two lines last had in common, remembered like the counts are. `None` when they
/// share none, or when either cannot be read.
pub fn merge_base(repo: &Repository, one: Oid, two: Oid) -> Option<Oid> {
    static BASES: OnceLock<Mutex<HashMap<Pair, Option<Oid>>>> = OnceLock::new();
    if repo.is_shallow() {
        return repo.merge_base(one, two).ok();
    }
    let bases = BASES.get_or_init(Default::default);
    if let Some(found) = bases.lock().ok().and_then(|b| b.get(&(one, two)).copied()) {
        return found;
    }
    let found = match repo.merge_base(one, two) {
        Ok(base) => Some(base),
        Err(e) if e.code() == git2::ErrorCode::NotFound => None,
        // Could not be read just now: not an answer worth keeping.
        Err(_) => return None,
    };
    if let Ok(mut bases) = bases.lock() {
        if bases.len() >= KEEP {
            bases.clear();
        }
        bases.insert((one, two), found);
    }
    found
}

/// The commits `pair.0` has that `pair.1` does not, newest first and at most `limit` of them:
/// the ones the ahead count counts. Remembered as well, since a branch with something to push
/// is asked about on every refresh until it is pushed.
pub fn only_ours(repo: &Repository, pair: Pair, limit: usize) -> Vec<Oid> {
    static LISTS: OnceLock<Mutex<HashMap<(Pair, usize), Vec<Oid>>>> = OnceLock::new();
    let lists = LISTS.get_or_init(Default::default);
    let fixed = !repo.is_shallow();
    if fixed {
        if let Some(found) = lists
            .lock()
            .ok()
            .and_then(|l| l.get(&(pair, limit)).cloned())
        {
            return found;
        }
    }
    let read = || {
        let mut walk = repo.revwalk()?;
        walk.push(pair.0)?;
        walk.hide(pair.1)?;
        walk.take(limit).collect::<Result<Vec<Oid>, git2::Error>>()
    };
    let Ok(found) = read() else {
        return Vec::new();
    };
    if let (true, Ok(mut lists)) = (fixed, lists.lock()) {
        if lists.len() >= KEPT_LISTS {
            lists.clear();
        }
        lists.insert((pair, limit), found.clone());
    }
    found
}

/// How many lists of commits to remember before starting over.
const KEPT_LISTS: usize = 500;

/// Answers every pair not asked before in one go, so [`ahead_behind`] has them ready.
///
/// One caller at a time: the branch list and the graph are read side by side and want the same
/// answers, and the second one waits for the first instead of walking it all again.
pub fn warm(repo: &Repository, pairs: impl IntoIterator<Item = Pair>) {
    static WARMING: Mutex<()> = Mutex::new(());
    if repo.is_shallow() {
        return;
    }
    let wanted: HashSet<Pair> = pairs.into_iter().filter(|(a, b)| a != b).collect();
    let _one_at_a_time = WARMING.lock();
    let missing: Vec<Pair> = match known().lock() {
        Ok(known) => wanted
            .into_iter()
            .filter(|p| !known.contains_key(p))
            .collect(),
        Err(_) => return,
    };
    if missing.len() < WORTH_READING_ALL {
        return;
    }
    let Some(history) = History::read(repo, missing.iter().flat_map(|(a, b)| [*a, *b])) else {
        return;
    };
    remember(
        missing
            .iter()
            .filter_map(|&pair| Some((pair, history.ahead_behind(pair)?))),
    );
}

/// Who descends from whom, for everything some commits can reach.
struct History {
    at: HashMap<Oid, u32>,
    /// Per commit its parents. A parent always has a lower number than its child.
    parents: Vec<Vec<u32>>,
}

impl History {
    fn read(repo: &Repository, tips: impl IntoIterator<Item = Oid>) -> Option<History> {
        let mut walk = repo.revwalk().ok()?;
        walk.set_sorting(git2::Sort::TOPOLOGICAL | git2::Sort::REVERSE)
            .ok()?;
        for tip in tips {
            walk.push(tip).ok()?;
        }
        let mut history = History {
            at: HashMap::new(),
            parents: Vec::new(),
        };
        // Oldest first, so the parents of a commit are in the table before it is.
        for oid in walk {
            let oid = oid.ok()?;
            let commit = repo.find_commit(oid).ok()?;
            let mut parents = Vec::with_capacity(commit.parent_count());
            for parent in commit.parent_ids() {
                parents.push(*history.at.get(&parent)?);
            }
            history.at.insert(oid, history.parents.len() as u32);
            history.parents.push(parents);
        }
        Some(history)
    }

    /// Goes down from both commits, newest number first, until everything left to look at is
    /// reached from both. Children come before their parents in that order, so what is known
    /// about a commit is final by the time it is looked at.
    fn ahead_behind(&self, (ours, theirs): Pair) -> Option<(usize, usize)> {
        const OURS: u8 = 1;
        const THEIRS: u8 = 2;
        const BOTH: u8 = OURS | THEIRS;
        let mut reached: HashMap<u32, u8> = HashMap::new();
        let mut queue = std::collections::BinaryHeap::new();
        // Commits in the queue that only one side reaches so far.
        let mut open = 0usize;
        for (oid, side) in [(ours, OURS), (theirs, THEIRS)] {
            let at = *self.at.get(&oid)?;
            reached.insert(at, side);
            queue.push(at);
            open += 1;
        }
        let (mut ahead, mut behind) = (0, 0);
        while open > 0 {
            let at = queue.pop()?;
            let side = reached[&at];
            match side {
                OURS => ahead += 1,
                THEIRS => behind += 1,
                _ => {}
            }
            if side != BOTH {
                open -= 1;
            }
            for &parent in &self.parents[at as usize] {
                match reached.get_mut(&parent) {
                    None => {
                        reached.insert(parent, side);
                        queue.push(parent);
                        if side != BOTH {
                            open += 1;
                        }
                    }
                    Some(known) if *known != BOTH && *known | side == BOTH => {
                        *known = BOTH;
                        open -= 1;
                    }
                    Some(_) => {}
                }
            }
        }
        Some((ahead, behind))
    }
}

fn remember(answers: impl IntoIterator<Item = (Pair, (usize, usize))>) {
    let Ok(mut known) = known().lock() else {
        return;
    };
    if known.len() >= KEEP {
        known.clear();
    }
    known.extend(answers);
}
