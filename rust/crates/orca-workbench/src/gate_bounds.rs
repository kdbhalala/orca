//! Element screen-bounds registry compiled only with `--features gate` for E2E mouse clicks.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{AnyElement, Bounds, IntoElement, Pixels, Styled as _, canvas};

thread_local! {
    static BOUNDS: RefCell<HashMap<String, Bounds<Pixels>>> = RefCell::new(HashMap::new());
}

pub fn get(id: &str) -> Option<Bounds<Pixels>> {
    BOUNDS.with(|map| map.borrow().get(id).copied())
}

pub fn clear() {
    BOUNDS.with(|map| map.borrow_mut().clear());
}

pub fn remove(id: &str) {
    BOUNDS.with(|map| {
        map.borrow_mut().remove(id);
    });
}

pub fn record(id: &str, bounds: Bounds<Pixels>) {
    BOUNDS.with(|map| map.borrow_mut().insert(id.to_owned(), bounds));
}

pub fn probe(id: impl Into<String>) -> AnyElement {
    let id = id.into();
    canvas(move |bounds, _, _| record(&id, bounds), |_, _, _, _| {})
        .absolute()
        .inset_0()
        .into_any_element()
}
