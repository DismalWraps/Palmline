//! Title buffers registered and let go: buffers, buffer objects, taken
//! buffers and readbacks, and their writes that go up whole.

use std::collections::BTreeMap;
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use std::sync::Arc;

use super::Shadow;
use super::memory::retire_copy;
use super::loose::{LOOSE, WINDOW};
use super::table::{Entry, buffers, buffers_mut};
use super::uploads::{Upload, owned_upload};

/// How the layer registers a title buffer (`crate::wcheap::registering`).
pub(crate) enum Registered {
    /// Mirrored, as any title memory.
    Mirrored,
    /// A buffer of the write-combined heap the GPU owns (`crate::wcheap`):
    /// with whether it has bytes the CPU wrote (initial data).
    Taken(bool),
    /// A buffer object of `crate::bufobj`.
    Uploaded(Arc<crate::bufobj::Object>),
}

/// A title buffer exists at `start` (`len` bytes). Inside the title's
/// creation of a buffer the write-combined heap gives to the GPU
/// (`crate::wcheap::registering`), it is taken here, before anything can
/// ask for its copy: a copy of another title buffer still registered over
/// its bytes (the buffer that had the address before, kept past its
/// release) is let go first, and windows outside buffers already over it
/// are counted (`crate::regions::Refused::WindowBefore`). Inside the
/// creation of a buffer object of `crate::bufobj` this registration is the
/// object's, and other title buffers still registered over its bytes are
/// let go the same way.
pub(crate) fn register(resource: usize, start: u64, len: u64) {
    let class = crate::wcheap::registering(start as usize, len as usize);
    insert(resource, start, len, class);
}

/// The buffer object `object` (`crate::bufobj`), which no resource of the
/// API registered inside its creation, at the creation's return: with
/// count x stride, under no resource (key 0).
pub(crate) fn register_object(object: Arc<crate::bufobj::Object>) {
    let (start, len) = (object.start as u64, object.len as u64);
    insert(0, start, len, Registered::Uploaded(object));
}

/// Whether a registered title buffer shares a byte with `[start, start +
/// len)`.
pub(crate) fn meets_registered(start: usize, len: usize) -> bool {
    let (start, end) = (start as u64, (start + len.max(1)) as u64);
    buffers().range(..(end, 0)).rev().take(256).any(|(_, e)| e.end > start)
}

/// Exercise the same take and registration as a creation without title hooks.
#[cfg(test)]
pub(crate) fn register_taken_for_test(resource: usize, start: u64, len: u64) {
    assert!(crate::regions::take(start as usize, len as usize));
    insert(resource, start, len, Registered::Taken(false));
}

fn insert(resource: usize, start: u64, len: u64, class: Registered) {
    let end = start + len;
    let take = match class {
        Registered::Taken(data) => Some(data),
        _ => None,
    };
    let uploaded = matches!(class, Registered::Uploaded(_));
    let mut stale: Vec<Arc<Shadow>> = Vec::new();
    // The end of an entry this one replaces under the same key, if longer:
    // its range is told changed too.
    let mut told = end;
    {
        let mut map = buffers_mut();
        // Another buffer registered over a buffer object in its class: its
        // entry is not the object's (counted, must be 0).
        if !uploaded
            && crate::bufobj::any()
            && map
                .range(..(end, 0))
                .rev()
                .take(256)
                .any(|(_, e)| e.end > start && e.object.as_ref().is_some_and(|o| o.in_class()))
        {
            crate::bufobj::registered_over(start as usize, len as usize);
        }
        if take.is_some() || uploaded {
            let over: Vec<(u64, usize)> = map
                .range(..(end, 0))
                .rev()
                .take(256)
                .filter(|(k, e)| e.end > start && (k.1 != resource || uploaded))
                .map(|(k, _)| *k)
                .collect();
            for key in over {
                let gone = map.remove(&key);
                if let Some(entry) = &gone {
                    crate::descriptor::stage::changed(key.0, entry.end);
                }
                let gone = gone.and_then(|e| e.shadow);
                if take.is_some() {
                    crate::wcheap::stale_entry(gone.is_some());
                }
                stale.extend(gone);
            }
        }
        let (taken, upload, object) = match class {
            Registered::Mirrored => (false, false, None),
            Registered::Taken(data) => (true, data, None),
            Registered::Uploaded(object) => (false, false, Some(object)),
        };
        insert_entry(
            &mut map,
            (start, resource),
            Entry { end, shadow: None, taken, upload, object },
            &mut told,
            &mut stale,
        );
        // The buffer answers for its range from now on (and the one it
        // replaced no more for its own). Told under the lock, as every
        // other change is: no find sees the new map with the old count.
        // Only a take changes clamp_outside_taken for adjacent views.
        if taken {
            crate::descriptor::stage::taken_changed(start, told);
        } else {
            crate::descriptor::stage::changed(start, told);
        }
    }
    for shadow in stale {
        retire_copy(shadow);
    }
    if take.is_some() {
        let windows = {
            let loose = LOOSE.lock().unwrap_or_else(|e| e.into_inner());
            loose.range((start.saturating_sub(WINDOW), 0)..(end, 0)).filter(|(k, _)| k.0 + k.1 > start).count()
        };
        for _ in 0..windows {
            crate::regions::refused(crate::regions::Refused::WindowBefore, start as usize, len as usize);
        }
    }
}

/// The buffer object `object` (`crate::bufobj`) is released, or another
/// creation took its memory: its entries go, however they were registered,
/// with their copies, which the lists and uploads that hold them keep
/// alive.
pub(crate) fn let_go_object(object: &Arc<crate::bufobj::Object>) {
    let start = object.start as u64;
    let gone: Vec<Arc<Shadow>> = {
        let mut map = buffers_mut();
        let keys: Vec<(u64, usize)> = map
            .range((start, 0)..=(start, usize::MAX))
            .filter(|(_, e)| e.object.as_ref().is_some_and(|o| Arc::ptr_eq(o, object)))
            .map(|(k, _)| *k)
            .collect();
        keys.into_iter()
            .filter_map(|k| map.remove(&k))
            .filter_map(|e| {
                crate::descriptor::stage::changed(start, e.end);
                e.shadow
            })
            .collect()
    };
    for shadow in gone {
        retire_copy(shadow);
    }
}

/// A write lock on the buffer object `object` (`crate::bufobj`) closed:
/// the whole object goes up from title memory to its copy, ordered before
/// the next submission ([`owned_sends`]); before its first use nothing
/// does (that use reads title memory).
pub(crate) fn object_written(object: &Arc<crate::bufobj::Object>) -> crate::bufobj::Closed {
    let start = object.start as u64;
    let shadow = {
        let map = buffers();
        map.range((start, 0)..=(start, usize::MAX))
            .find(|(_, e)| e.object.as_ref().is_some_and(|o| Arc::ptr_eq(o, object)))
            .and_then(|(_, e)| e.shadow.clone())
            .filter(|s| s.uploaded.is_some())
    };
    match shadow {
        Some(shadow) => {
            owned_upload(&shadow, Upload::Written);
            crate::bufobj::Closed::Sent
        }
        None => crate::bufobj::Closed::BeforeUse,
    }
}

/// The taken buffer at `start` (`crate::wcheap`) closed a write lock: the
/// whole buffer goes up from title memory to its copy, ordered before the
/// next submission ([`owned_sends`]), or when the copy is made if it is not
/// yet. Some(true) if it went up now, Some(false) if it waits for the copy,
/// None if no taken buffer is registered there.
pub(crate) fn taken_written(start: u64) -> Option<bool> {
    // Its copy made, as at most closes: found with the table left as it is.
    let made = buffers()
        .range((start, 0)..=(start, usize::MAX))
        .map(|(_, e)| e)
        .find(|e| e.taken)
        .and_then(|e| e.shadow.clone().filter(|s| s.taken));
    if let Some(shadow) = made {
        owned_upload(&shadow, Upload::Written);
        return Some(true);
    }
    let shadow = {
        let mut map = buffers_mut();
        let entry = map.range_mut((start, 0)..=(start, usize::MAX)).map(|(_, e)| e).find(|e| e.taken)?;
        match &entry.shadow {
            Some(shadow) if shadow.taken => shadow.clone(),
            _ => {
                entry.upload = true;
                return Some(false);
            }
        }
    };
    owned_upload(&shadow, Upload::Written);
    Some(true)
}

/// The readback object at `start` (`crate::copyback`) holds a CPU write
/// found at a lock's close: the whole object goes up from title memory to
/// its copy ahead of the next submission, or when the copy is made if it is
/// not yet. True if it went up now.
pub(crate) fn readback_written(start: u64) -> bool {
    let shadow = {
        let mut map = buffers_mut();
        let Some(entry) = map.range_mut((start, 0)..=(start, usize::MAX)).map(|(_, e)| e).find(|e| e.taken) else {
            return false;
        };
        match &entry.shadow {
            Some(shadow) if shadow.readback.is_some() => shadow.clone(),
            _ => {
                entry.upload = true;
                return false;
            }
        }
    };
    owned_upload(&shadow, Upload::Readback);
    true
}

/// Removes the taken copy and tells the heap pass which addresses can be mirrored
/// again. The ownership range can outlive the shadow table entry.
pub(crate) fn let_go_taken(start: u64, released_end: Option<usize>) {
    let gone = {
        let mut map = buffers_mut();
        let keys: Vec<(u64, usize)> =
            map.range((start, 0)..=(start, usize::MAX)).filter(|(_, e)| e.taken).map(|(k, _)| *k).collect();
        let mut end = released_end.map_or(start, |end| end as u64);
        let mut gone = Vec::new();
        for key in keys {
            if let Some(entry) = map.remove(&key) {
                end = end.max(entry.end);
                gone.extend(entry.shadow);
            }
        }
        crate::descriptor::stage::taken_changed(start, end);
        gone
    };
    for shadow in gone {
        retire_copy(shadow);
    }
}

pub(crate) fn insert_entry<S>(
    map: &mut BTreeMap<(u64, usize), Entry<S>>,
    key: (u64, usize),
    entry: Entry<S>,
    told: &mut u64,
    stale: &mut Vec<S>,
) {
    if let Some(old) = map.insert(key, entry) {
        *told = (*told).max(old.end);
        stale.extend(old.shadow);
    }
}

pub(crate) fn unregister_from<'a, S: 'a>(
    lock: impl FnOnce() -> std::sync::RwLockWriteGuard<'a, BTreeMap<(u64, usize), Entry<S>>>,
    resource: usize,
    start: u64,
    on_change: impl FnOnce(u64, u64),
    retire: impl FnOnce(S),
) {
    let gone = {
        let mut map = lock();
        // Another buffer or a window answers for its range from now on (told
        // under the lock).
        map.remove(&(start, resource)).and_then(|entry| {
            on_change(start, entry.end);
            entry.shadow
        })
    };
    if let Some(shadow) = gone {
        retire(shadow);
    }
}

/// The title released it; lists that still hold its copy keep it alive, and
/// any copy still stored in the table is retired outside `BUFFERS.write()`.
pub(crate) fn unregister(resource: usize, start: u64) {
    unregister_from(
        buffers_mut,
        resource,
        start,
        crate::descriptor::stage::changed,
        retire_copy,
    );
}

/// Whether `buffer` is the copy of a title buffer that holds `address`. Makes
/// none.
pub(crate) fn copies(address: u64, buffer: &ID3D12Resource) -> bool {
    buffers()
        .range(..=(address, usize::MAX))
        .rev()
        .take(64)
        .any(|(_, e)| e.end > address && e.shadow.as_ref().is_some_and(|s| s.buffer == *buffer))
}
