//! Thread-local switches of a translation, set for one call and set back however it ends.
//!
//! The translation runs on the host's pipeline workers, which catch a panic of one program's
//! translation and go on with the next (`palmline-gpu` `pipeline`). A switch left on by the
//! unwound program would change how every later program on that worker is translated, so the
//! value before is put back by a guard's drop, which runs on the unwind as on a return.

use std::cell::Cell;
use std::thread::LocalKey;

/// Puts `value` back into `cell` when dropped.
struct Restore<'a, T: Copy> {
    cell: &'a Cell<T>,
    value: T,
}

impl<T: Copy> Drop for Restore<'_, T> {
    fn drop(&mut self) {
        self.cell.set(self.value);
    }
}

/// Runs `f` with the thread-local `key` set to `value`; the value before is back when `f`
/// returns or unwinds.
pub(crate) fn with_cell<T: Copy + 'static, R>(
    key: &'static LocalKey<Cell<T>>,
    value: T,
    f: impl FnOnce() -> R,
) -> R {
    key.with(|cell| {
        let previous = cell.replace(value);
        let _restore = Restore { cell, value: previous };
        f()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static FLAG: Cell<bool> = const { Cell::new(false) };
    }

    #[test]
    fn the_value_before_is_back_after_an_unwind() {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_cell(&FLAG, true, || panic!("test unwind"));
        }));
        assert!(result.is_err());
        assert!(!FLAG.get());
    }

    #[test]
    fn nested_values_are_back_after_an_unwind() {
        with_cell(&FLAG, true, || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                with_cell(&FLAG, false, || panic!("nested test unwind"));
            }));
            assert!(result.is_err());
            assert!(FLAG.get());
        });
        assert!(!FLAG.get());
    }
}
