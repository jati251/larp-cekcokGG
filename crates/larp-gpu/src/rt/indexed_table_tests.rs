use super::next_indexed;

#[test]
fn sorted_cursor_matches_linear_lookup_for_sparse_indices() {
    let tables = [(1usize, 10usize), (4, 40), (7, 70)];
    let mut cursor = 0;

    for index in 0..9 {
        let expected = tables
            .iter()
            .find(|(at, _)| *at == index)
            .map(|(_, value)| value);
        assert_eq!(next_indexed(&tables, &mut cursor, index), expected);
    }
    assert_eq!(cursor, tables.len());
}

#[test]
#[ignore = "microbenchmark; run in release mode with --ignored --nocapture"]
fn benchmark_sorted_table_cursor() {
    use std::{hint::black_box, time::Instant};

    for (jobs, rounds) in [(64usize, 1_000usize), (256, 250), (1_024, 50), (4_096, 5)] {
        // Half the jobs have a table, matching a sparse set of top-level builds.
        let tables: Vec<(usize, usize)> =
            (0..jobs).step_by(2).map(|index| (index, index)).collect();

        let begin = Instant::now();
        for _ in 0..rounds {
            for job in 0..jobs {
                black_box(
                    tables
                        .iter()
                        .find(|(at, _)| *at == job)
                        .map(|(_, value)| value),
                );
            }
        }
        let linear = begin.elapsed();

        let begin = Instant::now();
        for _ in 0..rounds {
            let mut cursor = 0;
            for job in 0..jobs {
                black_box(next_indexed(&tables, &mut cursor, job));
            }
        }
        let sorted = begin.elapsed();

        println!(
            "rt_table_lookup jobs={jobs} tables={} rounds={rounds} linear_find={:.2} ms sorted_cursor={:.2} ms speedup={:.2}x",
            tables.len(),
            linear.as_secs_f64() * 1_000.0,
            sorted.as_secs_f64() * 1_000.0,
            linear.as_secs_f64() / sorted.as_secs_f64().max(1e-9),
        );
    }
}
