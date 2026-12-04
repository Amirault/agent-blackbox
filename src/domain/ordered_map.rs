//! An insertion-ordered map with JavaScript `Map` semantics: setting an
//! existing key keeps its position, deleting frees it.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::Hash;

/// Values live in `values` next to their insertion position; `order` lists the
/// keys by position (`None` once deleted), so lookups never index a slot.
#[derive(Clone, Debug)]
pub struct OrderedMap<K, V> {
    order: Vec<Option<K>>,
    values: HashMap<K, (usize, V)>,
}

impl<K: Clone + Eq + Hash, V> Default for OrderedMap<K, V> {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            values: HashMap::new(),
        }
    }
}

impl<K: Clone + Eq + Hash, V> OrderedMap<K, V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.values.contains_key(key)
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.values.get(key).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.values.get_mut(key).map(|(_, v)| v)
    }

    /// `map.set(key, value)`.
    pub fn insert(&mut self, key: K, value: V) {
        let next_position = self.order.len();
        match self.values.entry(key) {
            Entry::Occupied(mut entry) => entry.get_mut().1 = value,
            Entry::Vacant(entry) => {
                self.order.push(Some(entry.key().clone()));
                entry.insert((next_position, value));
            }
        }
    }

    /// The value for `key`, inserting `default()` at the end when absent.
    pub fn entry_or_insert_with(&mut self, key: K, default: impl FnOnce() -> V) -> &mut V {
        let next_position = self.order.len();
        match self.values.entry(key) {
            Entry::Occupied(entry) => &mut entry.into_mut().1,
            Entry::Vacant(entry) => {
                self.order.push(Some(entry.key().clone()));
                &mut entry.insert((next_position, default())).1
            }
        }
    }

    /// `map.delete(key)`.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let (position, value) = self.values.remove(key)?;
        if let Some(slot) = self.order.get_mut(position) {
            *slot = None;
        }
        Some(value)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.order
            .iter()
            .flatten()
            .filter_map(|key| self.values.get_key_value(key).map(|(k, (_, v))| (k, v)))
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, v)| v)
    }

    pub fn into_entries(self) -> impl Iterator<Item = (K, V)> {
        let mut values = self.values;
        self.order
            .into_iter()
            .flatten()
            .filter_map(move |key| values.remove(&key).map(|(_, v)| (key, v)))
    }
}

impl<K: Clone + Eq + Hash, V> FromIterator<(K, V)> for OrderedMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = Self::new();
        for (k, v) in iter {
            map.insert(k, v);
        }
        map
    }
}
