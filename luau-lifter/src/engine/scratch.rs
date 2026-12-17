//! Only vacant vectors cross the boundary between two function plans.
//! The cap is per buffer. A short function can still expand into many
//! register operands, so input length alone cannot bound retained storage.
pub(super) fn empty<T>(storage: &mut Vec<T>) {
    if storage.capacity().saturating_mul(std::mem::size_of::<T>()) > 32 * 1024 {
        *storage = Vec::new();
    } else {
        storage.clear();
    }
}
