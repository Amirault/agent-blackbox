//! Decay-safe merge of a stored session file with a fresh read.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use super::models::EventRecord;
use crate::js::string::{js_cmp, locale_compare};
use crate::js::{Object, Value};

/// Merge-only aggregation metadata can change when the same task is re-read.
const VOLATILE_META_KEYS: [&str; 2] = ["merged_count", "repeat"];
const SOURCE_SURROGATE_META_KEYS: [&str; 4] = ["block_id", "exchange_id", "task_event_index", "task_id"];
/// Meta a generation gained in 0.7.0: legacy stored files lack it.
const USAGE_META_KEYS: [&str; 2] = ["model", "usage"];

#[derive(Clone, Copy, PartialEq)]
enum KeyMode {
    Strong,
    Compatibility,
}

fn meta_of(event: &EventRecord) -> Option<&Object> {
    event.get("meta").and_then(Value::as_object)
}

/// Stable content identity used across exports. `seq` is always per-run. Only
/// Warp `agent_tasks` timestamps are mutable; stable timestamps remain part of all
/// other event identities so separate same-content queries/commands cannot merge.
/// Compatibility mode strips newly-added source IDs solely for matching legacy
/// stored files that predate those IDs.
fn event_key(event: &EventRecord, mode: KeyMode) -> String {
    let mut entries: Vec<(&String, &Value)> = meta_of(event)
        .map(|meta| {
            meta.iter()
                .filter(|(key, _)| {
                    !VOLATILE_META_KEYS.contains(&key.as_str())
                        && (mode == KeyMode::Strong
                            || !(SOURCE_SURROGATE_META_KEYS.contains(&key.as_str())
                                || USAGE_META_KEYS.contains(&key.as_str())))
                })
                .collect()
        })
        .unwrap_or_default();
    stable_sort_by(&mut entries, |a, b| locale_compare(a.0, b.0));
    let meta: Object = entries.into_iter().map(|(k, v)| (k.clone(), v.clone())).collect();

    let mut key = Object::new();
    for field in ["conversation_id", "label", "role", "kind", "content"] {
        if let Some(value) = event.get(field) {
            key.insert(field, value.clone());
        }
    }
    key.insert("meta", meta);
    if !has_mutable_task_timestamp(event)
        && let Some(ts) = event.get("ts")
    {
        key.insert("ts", ts.clone());
    }
    key.to_json()
}

fn has_mutable_task_timestamp(event: &EventRecord) -> bool {
    if event.get_str("kind") != Some("agent_message") {
        return false;
    }
    let Some(meta) = meta_of(event) else { return false };
    matches!(meta.get("task_id"), Some(Value::String(_)))
        || matches!(meta.get("task_event_index"), Some(Value::Number(_)))
        || matches!(meta.get("field_path"), Some(Value::String(_)))
}

fn has_source_surrogate(event: &EventRecord) -> bool {
    meta_of(event).is_some_and(|meta| meta.keys().any(|k| SOURCE_SURROGATE_META_KEYS.contains(&k.as_str())))
}

/// `a < b` for two JSON values, as JavaScript compares them.
pub fn js_less(a: Option<&Value>, b: Option<&Value>) -> bool {
    if let (Some(Value::String(x)), Some(Value::String(y))) = (a, b) {
        js_cmp(x, y) == Ordering::Less
    } else {
        let number = |v: Option<&Value>| -> f64 {
            match v {
                Some(Value::Number(n)) => *n,
                Some(Value::String(s)) => {
                    let t = crate::js::string::js_trim(s);
                    if t.is_empty() {
                        0.0
                    } else {
                        t.parse().unwrap_or(f64::NAN)
                    }
                }
                Some(Value::Bool(b)) => f64::from(u8::from(*b)),
                Some(Value::Null) => 0.0,
                _ => f64::NAN,
            }
        };
        number(a) < number(b)
    }
}

/// The comparator `(a, b) => a.ts < b.ts ? -1 : a.ts > b.ts ? 1 : 0`.
fn by_ts(a: &EventRecord, b: &EventRecord) -> Ordering {
    let (x, y) = (a.get("ts"), b.get("ts"));
    if js_less(x, y) {
        Ordering::Less
    } else if js_less(y, x) {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

/// A stable merge sort that, unlike `slice::sort_by`, never panics on an
/// inconsistent comparator (JavaScript's `Array.prototype.sort` does not either).
pub fn stable_sort_by<T>(items: &mut Vec<T>, mut compare: impl FnMut(&T, &T) -> Ordering) {
    /// Compare the items at positions `a` and `b` of `order`.
    fn compare_at<T>(
        items: &[T],
        order: &[usize],
        a: usize,
        b: usize,
        compare: &mut impl FnMut(&T, &T) -> Ordering,
    ) -> Ordering {
        let item = |position: usize| order.get(position).and_then(|&index| items.get(index));
        match (item(a), item(b)) {
            (Some(x), Some(y)) => compare(x, y),
            _ => Ordering::Equal,
        }
    }
    fn merge_sort<T>(
        order: &mut [usize],
        buffer: &mut Vec<usize>,
        items: &[T],
        compare: &mut impl FnMut(&T, &T) -> Ordering,
    ) {
        let n = order.len();
        if n <= 1 {
            return;
        }
        if n <= 16 {
            for i in 1..n {
                let mut j = i;
                while j > 0 && compare_at(items, order, j - 1, j, compare) == Ordering::Greater {
                    order.swap(j - 1, j);
                    j -= 1;
                }
            }
            return;
        }
        let mid = n / 2;
        let Some((left, right)) = order.split_at_mut_checked(mid) else {
            return;
        };
        merge_sort(left, buffer, items, compare);
        merge_sort(right, buffer, items, compare);
        if compare_at(items, order, mid - 1, mid, compare) != Ordering::Greater {
            return;
        }
        buffer.clear();
        let (left, right) = order.split_at(mid);
        let mut left = left.iter().copied().peekable();
        let mut right = right.iter().copied().peekable();
        while let (Some(&i), Some(&j)) = (left.peek(), right.peek()) {
            let ordering = match (items.get(j), items.get(i)) {
                (Some(y), Some(x)) => compare(y, x),
                _ => Ordering::Equal,
            };
            if ordering == Ordering::Less {
                buffer.push(j);
                right.next();
            } else {
                buffer.push(i);
                left.next();
            }
        }
        buffer.extend(left);
        buffer.extend(right);
        order.copy_from_slice(buffer);
    }
    let mut order: Vec<usize> = (0..items.len()).collect();
    let mut buffer = Vec::with_capacity(items.len());
    merge_sort(&mut order, &mut buffer, items, &mut compare);
    let mut slots: Vec<Option<T>> = items.drain(..).map(Some).collect();
    items.extend(
        order
            .into_iter()
            .filter_map(|index| slots.get_mut(index).and_then(Option::take)),
    );
}

fn claim_fresh_index(
    index: &HashMap<String, Vec<usize>>,
    cursors: &mut HashMap<String, usize>,
    consumed: &HashSet<usize>,
    key: &str,
) -> Option<usize> {
    let candidates = index.get(key)?;
    let mut cursor = cursors.get(key).copied().unwrap_or(0);
    while candidates
        .get(cursor)
        .is_some_and(|candidate| consumed.contains(candidate))
    {
        cursor += 1;
    }
    cursors.insert(key.to_string(), cursor + 1);
    candidates.get(cursor).copied()
}

/// Decay-safe merge of two event lists.
///
/// Fresh events are primary; stored events only fill gaps the source no longer
/// returns (full decay) or has evicted (partial ring-buffer eviction).
/// Overlapping re-read events dedup by stable source identity. Only Warp
/// `agent_tasks` ignore their mutable row timestamp, and legacy stored files use a
/// compatibility key that omits newly-added source IDs. Fresh content and meta
/// remain primary; only the earliest observed task timestamp is reconciled from
/// the stored copy.
///
/// The result is stably sorted by ts with a monotonic `seq` reassigned 1..N.
pub fn merge_event_lists(stored: &[EventRecord], fresh: &[EventRecord]) -> Vec<EventRecord> {
    let mut unioned: Vec<EventRecord> = fresh.to_vec();
    let mut by_strong: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_compat: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, event) in unioned.iter().enumerate() {
        by_strong.entry(event_key(event, KeyMode::Strong)).or_default().push(i);
        by_compat
            .entry(event_key(event, KeyMode::Compatibility))
            .or_default()
            .push(i);
    }

    let mut consumed: HashSet<usize> = HashSet::new();
    let mut strong_cursors = HashMap::new();
    let mut compat_cursors = HashMap::new();
    for stored_event in stored {
        let mut fresh_index = claim_fresh_index(
            &by_strong,
            &mut strong_cursors,
            &consumed,
            &event_key(stored_event, KeyMode::Strong),
        );
        if fresh_index.is_none() && !has_source_surrogate(stored_event) {
            fresh_index = claim_fresh_index(
                &by_compat,
                &mut compat_cursors,
                &consumed,
                &event_key(stored_event, KeyMode::Compatibility),
            );
        }
        let Some(fresh_index) = fresh_index else {
            unioned.push(stored_event.clone());
            continue;
        };
        consumed.insert(fresh_index);
        let Some(fresh_event) = unioned.get_mut(fresh_index) else {
            continue;
        };
        if has_mutable_task_timestamp(fresh_event) && js_less(stored_event.get("ts"), fresh_event.get("ts")) {
            let ts = stored_event.get("ts").cloned().unwrap_or_default();
            fresh_event.insert("ts", ts);
        }
    }

    stable_sort_by(&mut unioned, by_ts);
    for (i, event) in unioned.iter_mut().enumerate() {
        event.insert("seq", i + 1);
    }
    unioned
}
