use super::*;

#[test]
fn work_started_off_any_pool_runs_on_a_planning_thread() {
    let name = std::thread::spawn(|| on_planning_threads(|| std::thread::current().name().map(str::to_owned)))
        .join()
        .unwrap()
        .unwrap();
    assert_eq!(name.as_deref().map(|name| name.starts_with("firkin-plan-")), Some(true));
}

#[test]
fn work_started_on_a_caller_pool_keeps_that_pool_and_its_thread_count() {
    for threads in [1, 3] {
        let pool =
            ThreadPoolBuilder::new().num_threads(threads).thread_name(|i| format!("caller-{i}")).build().unwrap();
        let (count, name) = pool
            .install(|| {
                on_planning_threads(|| (rayon::current_num_threads(), std::thread::current().name().map(str::to_owned)))
            })
            .unwrap();
        assert_eq!((count, name.as_deref().map(|name| name.starts_with("caller-"))), (threads, Some(true)));
    }
}
