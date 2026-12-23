//! Which messages of a Claude Code chat the person took back.
//!
//! Every line of such a chat names the line before it (`parentUuid`; after a
//! compaction `logicalParentUuid`). A rewind deletes nothing: the next
//! message names a line further up as its parent, and what was typed after
//! that line stays in the file on a branch of its own. With that message the
//! client writes a `last-prompt` line that says `explicit` (seen with every
//! rewind in versions 2.1.330 to 2.1.352).
//!
//! A branch alone is no proof: parallel tool calls, two windows on one chat
//! or a chat resumed after a crash branch too. A message counts as taken back
//! only when all of this holds:
//! - the later message is the first of its branch, and the other branch
//!   begins with a message as well, not with the assistant's work;
//! - everything typed between the two stands on that other branch;
//! - the client's `explicit` line stands with the later message;
//! - no message goes on from that other branch later.
//!
//! Otherwise a message on a side branch stays the person's and is counted
//! ([`super::ReadStats::branched`]).

use std::collections::{HashMap, HashSet};

use serde::Deserialize;

/// How a line names its place.
#[derive(Debug, Default, Deserialize)]
pub(super) struct Link {
    pub(super) uuid: Option<String>,
    #[serde(rename = "parentUuid")]
    pub(super) parent: Option<String>,
    #[serde(rename = "logicalParentUuid")]
    pub(super) logical_parent: Option<String>,
}

/// What a line is for the shape of a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// A message sent to the assistant: where a rewind can go back to.
    Prompt,
    /// The assistant's work: its lines, tool results, a compaction's
    /// summary, a message typed while it worked.
    Work,
    /// Bookkeeping and what the client adds: says nothing.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parent {
    Root,
    Line(usize),
    /// Not among the lines read.
    Unknown,
}

#[derive(Debug)]
struct Node {
    parent: Parent,
    role: Role,
    /// The message it is, as an index into the reader's candidates.
    message: Option<usize>,
}

/// The lines read so far, and what became of the messages.
#[derive(Debug, Default)]
pub(super) struct Tree {
    ids: HashMap<String, usize>,
    nodes: Vec<Node>,
    /// Nodes that are messages, in the order of the file.
    messages: Vec<usize>,
    /// The messages a rewind with the last one takes back, until the
    /// client's line decides that it was one.
    fork: Vec<usize>,
    /// Messages taken back.
    back: HashSet<usize>,
    /// Messages on a branch the chat did not go on from, kept.
    aside: HashSet<usize>,
    /// The client said at all that the chat was set back.
    pub(super) said: bool,
    /// A message goes on from a line that was not read.
    pub(super) unknown_parent: bool,
}

impl Tree {
    /// Take in a line; `message` is its index when it is one of the
    /// person's.
    pub(super) fn add(&mut self, link: Link, role: Role, message: Option<usize>) {
        let Some(id) = link.uuid else { return };
        if self.ids.contains_key(&id) {
            // Written twice: its place is known.
            return;
        }
        let parent = match link.parent.or(link.logical_parent) {
            None => Parent::Root,
            Some(p) => self
                .ids
                .get(&p)
                .map_or(Parent::Unknown, |i| Parent::Line(*i)),
        };
        let at = self.nodes.len();
        self.ids.insert(id, at);
        self.nodes.push(Node {
            parent,
            role,
            message,
        });
        if role == Role::Prompt {
            self.settle_fork();
            if self.branches(at) {
                self.judge(at);
            }
        }
        if message.is_some() {
            self.messages.push(at);
        }
    }

    /// The client's line that the chat was set back.
    pub(super) fn set_back(&mut self) {
        self.said = true;
        for m in std::mem::take(&mut self.fork) {
            self.aside.remove(&m);
            self.back.insert(m);
        }
    }

    /// True when the prompt at `at`, or what the client put before it, does
    /// not go on from the line before in the file. The first line read has
    /// nothing before it to branch from.
    fn branches(&mut self, at: usize) -> bool {
        let mut i = at;
        while let Some(before) = i.checked_sub(1) {
            let parent = self.nodes.get(i).map(|n| n.parent);
            if parent != Some(Parent::Line(before)) {
                self.unknown_parent |= parent == Some(Parent::Unknown);
                return true;
            }
            if self.role(before) != Role::Other {
                return false;
            }
            i = before;
        }
        false
    }

    /// The line up from `at`, up to the start or a line not read.
    fn up(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(at), |i| match self.nodes.get(*i)?.parent {
            Parent::Line(p) => Some(p),
            _ => None,
        })
    }

    fn role(&self, i: usize) -> Role {
        self.nodes.get(i).map_or(Role::Other, |n| n.role)
    }

    fn starts_at_root(&self, line: &[usize]) -> bool {
        let top = line.last().and_then(|i| self.nodes.get(*i));
        top.is_some_and(|n| n.parent == Parent::Root)
    }

    /// The prompt at `at` begins a branch ([`Tree::branches`]): what of
    /// the messages before it stands on another branch, and whether that
    /// has the shape of a rewind.
    fn judge(&mut self, at: usize) {
        let mine: Vec<usize> = self.up(at).collect();
        let place: HashMap<usize, usize> = mine.iter().enumerate().map(|(k, i)| (*i, k)).collect();
        let rooted = self.starts_at_root(&mine);
        let (mut back, mut aside) = (Vec::new(), Vec::new());
        // The latest first: a rewind takes back all since where it went to.
        let mut together = true;
        for &m in self.messages.iter().rev() {
            let Some(message) = self.nodes.get(m).and_then(|n| n.message) else {
                continue;
            };
            if place.contains_key(&m) {
                // The chat goes on from it, whatever was said before.
                self.back.remove(&message);
                self.aside.remove(&message);
                together = false;
                continue;
            }
            if self.back.contains(&message) {
                continue;
            }
            let theirs: Vec<usize> = self.up(m).collect();
            let meet = theirs.iter().position(|i| place.contains_key(i));
            let (theirs, my_side) = match meet.and_then(|k| Some((k, theirs.get(k)?))) {
                Some((k, i)) => (&theirs[..k], place.get(i).copied().unwrap_or(mine.len())),
                None if rooted && self.starts_at_root(&theirs) => (&theirs[..], mine.len()),
                // A line between was not read: nothing says where it stands.
                None => {
                    together = false;
                    continue;
                }
            };
            let first = |line: &[usize]| {
                let mut l = line.iter().rev().copied();
                l.find(|i| self.role(*i) != Role::Other)
            };
            let shape = first(&mine[..my_side]) == Some(at)
                && first(theirs).is_some_and(|i| self.role(i) == Role::Prompt);
            if shape && together {
                back.push(message);
            } else {
                together = false;
                aside.push(message);
            }
        }
        self.aside.extend(aside);
        self.fork = back;
    }

    /// No line of the client came with the last fork: its messages stay.
    fn settle_fork(&mut self) {
        self.aside.extend(std::mem::take(&mut self.fork));
    }

    /// At the end of the file: the messages taken back, and those kept
    /// on a side branch.
    pub(super) fn finish(mut self) -> (HashSet<usize>, HashSet<usize>) {
        self.settle_fork();
        (self.back, self.aside)
    }
}
