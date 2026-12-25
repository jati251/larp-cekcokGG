use super::CardBudget;
use std::cell::RefCell;

struct Tracked<'a>(&'a RefCell<Vec<&'static str>>, &'static str);
impl Drop for Tracked<'_> {
    fn drop(&mut self) {
        self.0.borrow_mut().push(self.1);
    }
}

#[test]
fn last_list_borrower_drops_resource_before_placement() {
    let drops = RefCell::new(Vec::new());
    let budget = CardBudget::allocate(
        Some(Tracked(&drops, "space")),
        |_| Some(Tracked(&drops, "resource")),
        || panic!("charged twice"),
    )
    .unwrap();
    let list = std::rc::Rc::new(budget);
    let borrower = list.clone();
    drop(list);
    assert!(drops.borrow().is_empty());
    drop(borrower);
    assert_eq!(*drops.borrow(), ["resource", "space"]);
}

#[test]
fn failed_placement_returns_charge_before_committed_fallback() {
    let drops = RefCell::new(Vec::new());
    let budget = CardBudget::allocate(
        Some(Tracked(&drops, "space")),
        |_| None,
        || {
            assert_eq!(*drops.borrow(), ["space"]);
            Some(Tracked(&drops, "committed"))
        },
    )
    .unwrap();
    assert!(budget._space.is_none());
    drop(budget);
    assert_eq!(*drops.borrow(), ["space", "committed"]);
    assert!(CardBudget::<(), ()>::allocate(None, |_| unreachable!(), || None).is_none());
}
