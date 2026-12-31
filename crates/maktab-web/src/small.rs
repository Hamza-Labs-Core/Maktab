//! Small collections and sums for the launcher. Those of the standard library are written for
//! any size and any number, and each kind of them adds kilobytes to what everyone downloads.

/// A map for a few entries, in the order they came.
#[derive(Clone, Debug)]
pub(crate) struct SmallMap<K, V>(Vec<(K, V)>);

impl<K, V> Default for SmallMap<K, V> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<K: Copy + PartialEq, V> SmallMap<K, V> {
    fn at(&self, key: K) -> Option<usize> {
        self.0.iter().position(|(known, _)| *known == key)
    }

    pub(crate) fn insert(&mut self, key: K, value: V) {
        match self.at(key) {
            Some(at) => self.0[at].1 = value,
            None => self.0.push((key, value)),
        }
    }

    pub(crate) fn remove(&mut self, key: K) -> Option<V> {
        self.at(key).map(|at| self.0.remove(at).1)
    }

    pub(crate) fn get(&self, key: K) -> Option<&V> {
        self.at(key).map(|at| &self.0[at].1)
    }

    pub(crate) fn get_mut(&mut self, key: K) -> Option<&mut V> {
        self.at(key).map(|at| &mut self.0[at].1)
    }

    pub(crate) fn contains_key(&self, key: K) -> bool {
        self.at(key).is_some()
    }

    pub(crate) fn iter(&self) -> std::slice::Iter<'_, (K, V)> {
        self.0.iter()
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.0.iter().map(|(_, value)| value)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

/// Put a short list in order. Items that are equal stay as they came.
pub(crate) fn put_in_order<T>(items: &mut [T], comes_before: impl Fn(&T, &T) -> bool) {
    for end in 1..items.len() {
        let mut at = end;
        while at > 0 && comes_before(&items[at], &items[at - 1]) {
            items.swap(at, at - 1);
            at -= 1;
        }
    }
}

/// How far a point is from another, along both sides.
pub(crate) fn distance(across: f64, down: f64) -> f64 {
    (across * across + down * down).sqrt()
}

/// Sine and cosine. The browser has them, so the launcher does not bring its own.
#[cfg(target_arch = "wasm32")]
pub(crate) fn sin_cos(angle: f32) -> (f32, f32) {
    let angle = f64::from(angle);
    (
        js_sys::Math::sin(angle) as f32,
        js_sys::Math::cos(angle) as f32,
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sin_cos(angle: f32) -> (f32, f32) {
    angle.sin_cos()
}

/// The angle of a direction.
#[cfg(target_arch = "wasm32")]
pub(crate) fn angle_of(down: f32, across: f32) -> f32 {
    js_sys::Math::atan2(f64::from(down), f64::from(across)) as f32
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn angle_of(down: f32, across: f32) -> f32 {
    down.atan2(across)
}
