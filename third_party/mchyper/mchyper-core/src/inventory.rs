//! Conservation-checked fixed-size inventory: every mutation either
//! preserves the total count per [`ItemId`] or explicitly accounts for
//! the change (insert leftover / take returned), so item duplication or
//! loss is detectable by comparing [`Inventory::item_totals`] against an
//! independently tracked expectation.

use std::collections::BTreeMap;

/// Identifier of an item type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ItemId(pub u32);

/// A stack of identical items occupying one slot.
///
/// Invariant whenever a stack is present in a slot:
/// `1 <= count <= max_stack` and `max_stack >= 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ItemStack {
    /// Which item type this stack holds.
    pub item: ItemId,
    /// Number of items in the stack.
    pub count: u16,
    /// Maximum stack size for this stack.
    pub max_stack: u16,
}

/// Errors returned by fallible [`Inventory`] operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvError {
    /// A slot index was outside the inventory.
    OutOfBounds {
        /// The offending slot index.
        slot: usize,
    },
}

/// A fixed-size inventory with a selected hotbar slot.
///
/// `slots` and `selected_hotbar` are public so tests can plant
/// corruption and verify [`Inventory::check_invariants`] catches it;
/// production code should mutate through the methods, which maintain
/// the invariants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    /// Fixed slot array; `None` is an empty slot.
    pub slots: Vec<Option<ItemStack>>,
    /// Currently selected hotbar slot; must be `< slots.len()` when
    /// the inventory is non-empty.
    pub selected_hotbar: usize,
}

impl Inventory {
    /// Creates an inventory with `slot_count` empty slots.
    pub fn new(slot_count: usize) -> Self {
        Self {
            slots: vec![None; slot_count],
            selected_hotbar: 0,
        }
    }

    /// Number of slots (fixed at construction).
    pub const fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// The stack in `slot`, if the index is in bounds.
    pub fn get_slot(&self, slot: usize) -> Option<&ItemStack> {
        self.slots.get(slot).and_then(Option::as_ref)
    }

    /// Inserts up to `count` of `item`, merging into existing partial
    /// stacks of the same item first, then empty slots. Returns the
    /// exact leftover that did not fit. A `max_stack` of 0 fits
    /// nothing, so the whole `count` is returned as leftover.
    pub fn insert(&mut self, item: ItemId, count: u16, max_stack: u16) -> u16 {
        if count == 0 {
            return 0;
        }
        if max_stack == 0 {
            return count;
        }
        let mut remaining = u32::from(count);
        // Merge into existing partial stacks of the same item first.
        for slot in &mut self.slots {
            if remaining == 0 {
                break;
            }
            if let Some(stack) = slot
                && stack.item == item
                && stack.count < stack.max_stack
            {
                let room = u32::from(stack.max_stack - stack.count);
                let moved = remaining.min(room);
                stack.count += moved as u16;
                remaining -= moved;
            }
        }
        // Then occupy empty slots.
        for slot in &mut self.slots {
            if remaining == 0 {
                break;
            }
            if slot.is_none() {
                let moved = remaining.min(u32::from(max_stack));
                *slot = Some(ItemStack {
                    item,
                    count: moved as u16,
                    max_stack,
                });
                remaining -= moved;
            }
        }
        remaining as u16
    }

    /// Removes up to `amount` items from `slot`, clearing the slot to
    /// `None` when its count reaches 0. Returns the removed stack
    /// (with the slot's `max_stack`), or `None` for an out-of-bounds
    /// or empty slot, or a zero `amount`.
    pub fn take(&mut self, slot: usize, amount: u16) -> Option<ItemStack> {
        if amount == 0 {
            return None;
        }
        let stack = (*self.slots.get(slot)?)?;
        let removed = amount.min(stack.count);
        if removed == stack.count {
            self.slots[slot] = None;
        } else if let Some(Some(s)) = self.slots.get_mut(slot) {
            s.count -= removed;
        }
        Some(ItemStack {
            count: removed,
            ..stack
        })
    }

    /// Swaps the contents of two slots. Bounds are checked strictly;
    /// the total count per item is strictly conserved.
    pub fn swap_slots(&mut self, a: usize, b: usize) -> Result<(), InvError> {
        if a >= self.slots.len() {
            return Err(InvError::OutOfBounds { slot: a });
        }
        if b >= self.slots.len() {
            return Err(InvError::OutOfBounds { slot: b });
        }
        self.slots.swap(a, b);
        Ok(())
    }

    /// Moves up to `amount` items from `src_slot` in this inventory
    /// into `dst_slot` of `dst`, strictly conserving total item
    /// counts across both inventories. Returns the moved count.
    ///
    /// Behaviour by destination contents:
    /// - empty: moves `min(amount, src.count)` items.
    /// - same item: merges up to the destination stack's
    ///   `max_stack`; if the destination is full and the whole source
    ///   stack is being moved, the two stacks are swapped instead.
    /// - different item: swaps only when moving the full source
    ///   stack (`amount >= src.count`); a partial move into a
    ///   different occupied slot moves nothing (`Ok(0)`).
    ///
    /// An empty source slot or a zero `amount` is `Ok(0)`.
    pub fn transfer_to(
        &mut self,
        src_slot: usize,
        dst: &mut Inventory,
        dst_slot: usize,
        amount: u16,
    ) -> Result<u16, InvError> {
        if src_slot >= self.slots.len() {
            return Err(InvError::OutOfBounds { slot: src_slot });
        }
        if dst_slot >= dst.slots.len() {
            return Err(InvError::OutOfBounds { slot: dst_slot });
        }
        if amount == 0 {
            return Ok(0);
        }
        let Some(src) = self.slots[src_slot] else {
            return Ok(0);
        };
        let desired = amount.min(src.count);
        match dst.slots[dst_slot] {
            None => {
                dst.slots[dst_slot] = Some(ItemStack {
                    item: src.item,
                    count: desired,
                    max_stack: src.max_stack,
                });
                self.remove_count(src_slot, desired);
                Ok(desired)
            }
            Some(dst_stack) if dst_stack.item == src.item => {
                let room = dst_stack.max_stack.saturating_sub(dst_stack.count);
                let moved = desired.min(room);
                if moved > 0 {
                    dst.slots[dst_slot] = Some(ItemStack {
                        count: dst_stack.count + moved,
                        ..dst_stack
                    });
                    self.remove_count(src_slot, moved);
                    Ok(moved)
                } else if desired == src.count {
                    // Full destination, full-stack move: swap stacks.
                    dst.slots[dst_slot] = self.slots[src_slot].take();
                    self.slots[src_slot] = Some(dst_stack);
                    Ok(src.count)
                } else {
                    Ok(0)
                }
            }
            Some(dst_stack) => {
                if desired == src.count {
                    dst.slots[dst_slot] = self.slots[src_slot].take();
                    self.slots[src_slot] = Some(dst_stack);
                    Ok(src.count)
                } else {
                    Ok(0)
                }
            }
        }
    }

    /// Decrements the stack at `slot` by `n`, clearing it at zero.
    /// Caller guarantees `1 <= n <= count`.
    fn remove_count(&mut self, slot: usize, n: u16) {
        let remaining = match self.slots.get(slot) {
            Some(Some(stack)) => stack.count - n,
            _ => return,
        };
        if remaining == 0 {
            self.slots[slot] = None;
        } else if let Some(Some(stack)) = self.slots.get_mut(slot) {
            stack.count = remaining;
        }
    }

    /// Total count per item across all slots, for conservation proofs.
    pub fn item_totals(&self) -> BTreeMap<ItemId, u64> {
        let mut totals: BTreeMap<ItemId, u64> = BTreeMap::new();
        for stack in self.slots.iter().flatten() {
            *totals.entry(stack.item).or_insert(0) += u64::from(stack.count);
        }
        totals
    }

    /// Checks every slot invariant: non-empty slots hold a stack with
    /// `1 <= count <= max_stack` (and `max_stack >= 1`), and the
    /// selected hotbar slot is in bounds for a non-empty inventory.
    pub fn check_invariants(&self) -> Result<(), String> {
        for (index, slot) in self.slots.iter().enumerate() {
            if let Some(stack) = slot {
                if stack.max_stack == 0 {
                    return Err(format!("slot {index}: max_stack is 0"));
                }
                if stack.count == 0 {
                    return Err(format!("slot {index}: zero-count stack present"));
                }
                if stack.count > stack.max_stack {
                    return Err(format!(
                        "slot {index}: count {} exceeds max_stack {}",
                        stack.count, stack.max_stack
                    ));
                }
            }
        }
        if !self.slots.is_empty() && self.selected_hotbar >= self.slots.len() {
            return Err(format!(
                "selected_hotbar {} out of bounds for {} slots",
                self.selected_hotbar,
                self.slots.len()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_merges_then_occupies_then_reports_leftover() {
        let mut inv = Inventory::new(2);
        assert_eq!(inv.insert(ItemId(1), 20, 16), 0);
        assert_eq!(inv.item_totals(), BTreeMap::from([(ItemId(1), 20)]));
        // Both slots are occupied (16 + 4); only 12 fit in the partial.
        assert_eq!(inv.insert(ItemId(1), 28, 16), 16);
        assert_eq!(inv.item_totals(), BTreeMap::from([(ItemId(1), 32)]));
        // Now full: everything is leftover.
        assert_eq!(inv.insert(ItemId(1), 5, 16), 5);
        inv.check_invariants().unwrap();
        assert_eq!(inv.insert(ItemId(2), 0, 16), 0);
        assert_eq!(inv.insert(ItemId(2), 3, 0), 3);
    }

    #[test]
    fn take_clears_slot_at_zero_and_bounds_are_safe() {
        let mut inv = Inventory::new(1);
        inv.insert(ItemId(7), 4, 16);
        let taken = inv.take(0, 99).unwrap();
        assert_eq!(taken.count, 4);
        assert_eq!(inv.get_slot(0), None);
        assert!(inv.take(0, 1).is_none());
        assert!(inv.take(9, 1).is_none());
        assert!(inv.take(0, 0).is_none());
    }

    #[test]
    fn transfer_conserves_across_merge_swap_and_empty() {
        let mut a = Inventory::new(2);
        let mut b = Inventory::new(2);
        a.insert(ItemId(1), 10, 16);
        b.insert(ItemId(1), 12, 16);
        b.insert(ItemId(2), 3, 16);
        let before_a = a.item_totals();
        let before_b = b.item_totals();
        // Merge same item, partial.
        assert_eq!(a.transfer_to(0, &mut b, 0, 3).unwrap(), 3);
        // Different item, partial move: nothing moves.
        assert_eq!(a.transfer_to(0, &mut b, 1, 2).unwrap(), 0);
        // Different item, full-stack move: swap.
        assert_eq!(a.transfer_to(0, &mut b, 1, 99).unwrap(), 7);
        // Totals across both inventories are conserved throughout.
        let mut after: BTreeMap<ItemId, u64> = BTreeMap::new();
        for (k, v) in a.item_totals().into_iter().chain(b.item_totals()) {
            *after.entry(k).or_insert(0) += v;
        }
        let mut before: BTreeMap<ItemId, u64> = BTreeMap::new();
        for (k, v) in before_a.into_iter().chain(before_b) {
            *before.entry(k).or_insert(0) += v;
        }
        assert_eq!(after, before);
        a.check_invariants().unwrap();
        b.check_invariants().unwrap();
        assert_eq!(
            a.transfer_to(5, &mut b, 0, 1),
            Err(InvError::OutOfBounds { slot: 5 })
        );
        assert_eq!(
            a.transfer_to(0, &mut b, 5, 1),
            Err(InvError::OutOfBounds { slot: 5 })
        );
    }
}
