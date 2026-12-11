//! Fast hash maps and sets, and [`Reuse`]: collections emptied for use again, given back
//! their memory when they grew past [`KEEP_BYTES`].




/// The most bytes of capacity one container of a list's ([`Deferred`],
/// `crate::draw::State`) keeps across the list's reset; one that grew
/// past it is let go and starts empty, as every one did before. A list's
/// reset dropped every container, and each recording grew them again
/// (a run's profile: heap allocation 6% of the recording threads'
/// samples, with the vectors' and maps' growth among it). The bound keeps
/// one large recording from holding its memory for the run on a host list
/// that later records little (host lists move between the title's lists
/// through `crate::list`'s idle ones; rtoff1 had 887 alive), and bounds
/// what clearing a map costs (it walks the map's whole capacity). Not
/// measured: how large lists' containers grow.
pub(crate) const KEEP_BYTES: usize = 256 << 10;

/// The per-list maps' and sets' hasher: their keys are pointers,
/// addresses and small numbers the layer makes, each mixed once
/// (`crate::descriptor::stage::KeyHasher`) in place of SipHash.
pub(crate) type FastHash = std::hash::BuildHasherDefault<crate::descriptor::stage::KeyHasher>;
pub(crate) type FastMap<K, V> = std::collections::HashMap<K, V, FastHash>;
pub(crate) type FastSet<K> = std::collections::HashSet<K, FastHash>;

/// Emptied for the next use, with its capacity kept up to [`KEEP_BYTES`].
/// The elements are dropped in the same order either way.
pub(crate) trait Reuse {
    fn reuse(&mut self);
}

impl<T> Reuse for Vec<T> {
    fn reuse(&mut self) {
        if self.capacity().saturating_mul(std::mem::size_of::<T>()) > KEEP_BYTES {
            *self = Vec::new();
        } else {
            self.clear();
        }
    }
}

impl<K, V, S: Default> Reuse for std::collections::HashMap<K, V, S> {
    fn reuse(&mut self) {
        if self.capacity().saturating_mul(std::mem::size_of::<(K, V)>()) > KEEP_BYTES {
            *self = Self::default();
        } else {
            self.clear();
        }
    }
}

impl<K, S: Default> Reuse for std::collections::HashSet<K, S> {
    fn reuse(&mut self) {
        if self.capacity().saturating_mul(std::mem::size_of::<K>()) > KEEP_BYTES {
            *self = Self::default();
        } else {
            self.clear();
        }
    }
}
