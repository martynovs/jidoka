//! Unit tests for `jidoka_domain::silence` (including tracked `wrq` wait exemption).

use std::collections::{BTreeMap, BTreeSet};

use jidoka_domain::silence::{Watch, Watched};

#[test]
fn worker_in_tracked_wrq_job_is_not_marked_silent() {
    let mut workers = BTreeMap::new();
    workers.insert(
        "w1".to_owned(),
        Watched {
            heard: 0,
            limit: 1,
            waiting_until: 0,
            faulty: false,
        },
    );
    let wrq_busy: BTreeSet<String> = ["w1".to_owned()].into_iter().collect();
    let busy = Watch::restore(workers.clone(), BTreeSet::new(), false).with_wrq_busy(wrq_busy);
    assert_eq!(busy.sweep(5).opened.len(), 0);

    let idle = Watch::restore(workers, BTreeSet::new(), false);
    assert_eq!(
        idle.sweep(5).opened,
        ["w1".to_owned()].into_iter().collect()
    );
}
