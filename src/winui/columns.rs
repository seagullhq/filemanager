//! The detail columns: their order and widths, and the pure steps that change them.
//! The header wiring is described in `columns_hooks.md` in the scratchpad.

use std::collections::BTreeMap;

use crate::settings::COLUMN_KEYS;

/// The narrowest and widest a fixed column can be, in pixels.
pub const MIN_WIDTH: u32 = 60;
pub const MAX_WIDTH: u32 = 600;
/// Used for a fixed column without a saved width.
const FALLBACK_WIDTH: u32 = 120;

/// Moves the item at `from` so that it ends up at index `to`. `to` is clamped to the
/// end. An out-of-range `from` returns the order unchanged.
#[allow(dead_code)] // Called by the header drag hooks, see columns_hooks.md.
pub fn move_column(order: &[String], from: usize, to: usize) -> Vec<String> {
    let mut moved = order.to_vec();
    if from >= moved.len() {
        return moved;
    }
    let item = moved.remove(from);
    moved.insert(to.min(moved.len()), item);
    moved
}

/// The width after a drag of `delta` pixels, kept within `MIN_WIDTH..=MAX_WIDTH`.
#[allow(dead_code)] // Called by the header resize hooks, see columns_hooks.md.
pub fn resize(width: u32, delta: i32) -> u32 {
    let wanted = i64::from(width) + i64::from(delta);
    wanted.clamp(i64::from(MIN_WIDTH), i64::from(MAX_WIDTH)) as u32
}

/// A saved order made usable: unknown and repeated keys are dropped, and missing keys
/// are added at the end in their default order.
pub fn normalize(order: &[String]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for key in order {
        if COLUMN_KEYS.contains(&key.as_str()) && !result.contains(key) {
            result.push(key.clone());
        }
    }
    for key in COLUMN_KEYS {
        if !result.iter().any(|saved| saved == key) {
            result.push(key.to_string());
        }
    }
    result
}

/// The width of a fixed column, kept within the limits.
pub fn width_of(widths: &BTreeMap<String, u32>, key: &str) -> u32 {
    widths
        .get(key)
        .copied()
        .unwrap_or(FALLBACK_WIDTH)
        .clamp(MIN_WIDTH, MAX_WIDTH)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn move_column_moves_forward_and_backward() {
        let order = keys(&["name", "type", "created", "size"]);
        assert_eq!(
            move_column(&order, 0, 2),
            keys(&["type", "created", "name", "size"])
        );
        assert_eq!(
            move_column(&order, 3, 0),
            keys(&["size", "name", "type", "created"])
        );
        assert_eq!(move_column(&order, 1, 1), order);
    }

    #[test]
    fn move_column_clamps_the_target_and_ignores_bad_sources() {
        let order = keys(&["name", "type", "size"]);
        assert_eq!(move_column(&order, 0, 99), keys(&["type", "size", "name"]));
        assert_eq!(move_column(&order, 7, 0), order);
        assert!(move_column(&[], 0, 0).is_empty());
    }

    #[test]
    fn resize_adds_the_delta_and_clamps() {
        assert_eq!(resize(150, 25), 175);
        assert_eq!(resize(150, -50), 100);
        assert_eq!(resize(100, -1000), MIN_WIDTH);
        assert_eq!(resize(590, 1000), MAX_WIDTH);
        assert_eq!(resize(MAX_WIDTH, 1), MAX_WIDTH);
        assert_eq!(resize(MIN_WIDTH, -1), MIN_WIDTH);
        assert_eq!(resize(u32::MAX, i32::MAX), MAX_WIDTH);
    }

    #[test]
    fn normalize_drops_unknown_and_repeated_keys_and_adds_missing_ones() {
        assert_eq!(
            normalize(&keys(&["size", "bogus", "size", "name"])),
            keys(&["size", "name", "type", "created", "modified"])
        );
        assert_eq!(normalize(&[]), keys(&COLUMN_KEYS));
        assert_eq!(normalize(&keys(&COLUMN_KEYS)), keys(&COLUMN_KEYS));
    }

    #[test]
    fn width_of_uses_the_saved_width_clamped_or_a_fallback() {
        let mut widths = BTreeMap::new();
        widths.insert("type".to_string(), 10);
        widths.insert("size".to_string(), 900);
        widths.insert("created".to_string(), 200);
        assert_eq!(width_of(&widths, "type"), MIN_WIDTH);
        assert_eq!(width_of(&widths, "size"), MAX_WIDTH);
        assert_eq!(width_of(&widths, "created"), 200);
        assert_eq!(width_of(&widths, "modified"), FALLBACK_WIDTH);
    }
}
