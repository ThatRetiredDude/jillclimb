//! Private for-in cursors. Slot order encodes a queue of pending keys
//! and a stack of visited keys. Snapshots store roles instead of links.
#![no_std]

use jillclimb_value::{ObjectId, StringId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ForIn {
    pub object: Option<ObjectId>,
    pub pending: Option<ForInKeyId>,
    pub visited: Option<ForInKeyId>,
}

impl ForIn {
    pub const fn new(object: Option<ObjectId>) -> Self {
        Self {
            object,
            pending: None,
            visited: None,
        }
    }

    pub fn role(&self, id: ForInKeyId, key: &ForInKey) -> KeyRole {
        match key.list {
            ForInList::Visited if self.visited.is_some() => KeyRole::Visited,
            ForInList::Pending if self.pending.is_some_and(|head| id.0 >= head.0) => {
                KeyRole::Pending
            }
            ForInList::Visited | ForInList::Pending => KeyRole::Consumed,
        }
    }

    /// Replay roles in slot order. A pending queue occupies one level,
    /// ending before the visited entry for the last yielded key.
    pub fn replay(&mut self, id: ForInKeyId, role: KeyRole) -> Option<Replay> {
        match role {
            KeyRole::Consumed if self.pending.is_none() => Some(Replay::Consumed),
            KeyRole::Pending if self.object.is_some() && !self.visited_after_pending() => {
                let head = self.pending;
                self.pending.get_or_insert(id);
                Some(Replay::Insert(ForInList::Pending, head))
            }
            KeyRole::Visited if self.object.is_some() => {
                Some(Replay::Insert(ForInList::Visited, self.visited.replace(id)))
            }
            KeyRole::Consumed | KeyRole::Pending | KeyRole::Visited => None,
        }
    }

    pub const fn visited_after_pending(&self) -> bool {
        matches!((self.pending, self.visited), (Some(head), Some(last)) if head.0 < last.0)
    }
}

#[derive(Clone, Copy)]
pub struct ForInKey {
    owner: ForInId,
    list: ForInList,
    pub name: StringId,
    pub next: Option<ForInKeyId>,
}

impl ForInKey {
    pub const fn relocate_owner(&mut self, owner: ForInId) {
        self.owner = owner;
    }
    /// Return the new node and any pending tail to link at publication.
    /// A visited node links backward without modifying its predecessor.
    pub const fn insert(
        owner: ForInId,
        list: ForInList,
        name: StringId,
        previous: Option<ForInKeyId>,
    ) -> (Self, Option<ForInKeyId>) {
        let (next, tail) = match list {
            ForInList::Pending => (None, previous),
            ForInList::Visited => (previous, None),
        };
        (
            Self {
                owner,
                list,
                name,
                next,
            },
            tail,
        )
    }

    pub const fn owner(&self) -> ForInId {
        self.owner
    }

    /// Each link must stay inside the cursor's acyclic list.
    pub fn belongs_to(&self, owner: ForInId, id: ForInKeyId, list: ForInList) -> bool {
        if self.owner != owner || self.list != list || id.0 <= owner.0 {
            return false;
        }
        self.next.is_none_or(|next| match list {
            ForInList::Pending => id.0 < next.0,
            ForInList::Visited => id.0 > next.0,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ForInId(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ForInKeyId(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ForInList {
    Pending,
    Visited,
}

/// Only the live suffix of a level's keys is pending. Consumed entries
/// keep their slot positions without conveying any list links.
#[derive(Clone, Copy)]
pub enum KeyRole {
    Consumed,
    Pending,
    Visited,
}

pub enum Replay {
    Consumed,
    Insert(ForInList, Option<ForInKeyId>),
}
