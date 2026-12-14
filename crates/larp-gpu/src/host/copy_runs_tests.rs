use super::*;

/// A tail's zeros come in pieces of the zeros' size at most, end to
/// end from the upload's end, all of the tail and nothing past it.
#[test]
fn zero_pieces_cover_the_tail_and_nothing_else() {
    assert_eq!(zero_pieces(1024, 0).count(), 0);
    assert_eq!(zero_pieces(1024, 64_512).collect::<Vec<_>>(), [(1024, 64_512)]);
    assert_eq!(zero_pieces(0, ZEROS_LEN).collect::<Vec<_>>(), [(0, ZEROS_LEN)]);
    assert_eq!(
        zero_pieces(100, 2 * ZEROS_LEN + 7).collect::<Vec<_>>(),
        [(100, ZEROS_LEN), (100 + ZEROS_LEN, ZEROS_LEN), (100 + 2 * ZEROS_LEN, 7)]
    );
}

#[test]
fn copy_spans_bridge_neighbours_and_reject_conflicts_without_mutating() {
    let mut spans = Spans::default();
    let mut scratch = Vec::new();
    for start in [0, 8, 16, 24] {
        assert!(spans.try_add_disjoint(start, start + 4));
    }
    assert!(spans.try_add_disjoint(4, 8));
    assert!(!spans.try_add_disjoint(11, 16));
    assert_eq!(spans.0, [(0, 12), (16, 20), (24, 28)].into());
    assert!(spans.add_if_uncovered(10, 24, &mut scratch));
    assert!(!spans.add_if_uncovered(0, 28, &mut scratch));
    assert_eq!(spans.0, [(0, 28)].into());
}

#[test]
fn repeated_copy_spans_keep_the_last_input_index() {
    let mut batch = Vec::new();
    for _ in 0..32 {
        batch.extend([(1, 12, 7), (2, 12, 7), (1, 19, 7)]);
    }
    let runs = copy_runs_core(batch.len(), |i| batch[i]);
    assert_eq!(runs, vec![vec![93, 94, 95]]);
    assert_eq!(runs, copy_runs_ref(&batch));

    // A shorter write at the same start, a partial overlap, and
    // an empty span must retain the general planner's semantics.
    for tail in [(1, 12, 5), (1, 18, 3), (1, 19, 0)] {
        batch.push(tail);
        assert_eq!(copy_runs_core(batch.len(), |i| batch[i]), copy_runs_ref(&batch));
        batch.pop();
    }
}

fn copy_runs_ref(copies: &[(usize, u64, u64)]) -> Vec<Vec<usize>> {
    if copies.is_empty() {
        return Vec::new();
    }
    if copies.len() == 1 {
        return vec![vec![0]];
    }
    let mut later: std::collections::HashMap<usize, Spans> = std::collections::HashMap::new();
    let mut kept = vec![false; copies.len()];
    let mut scratch = Vec::new();
    for (i, &(to, at, len)) in copies.iter().enumerate().rev() {
        let later = later.entry(to).or_default();
        if !later.covers(at, at + len) {
            kept[i] = true;
            later.add(at, at + len, &mut scratch);
        }
    }
    let mut runs: Vec<Vec<usize>> = Vec::new();
    let mut run: std::collections::HashMap<usize, Spans> = std::collections::HashMap::new();
    for (i, &(to, at, len)) in copies.iter().enumerate().filter(|(i, _)| kept[*i]) {
        if runs.is_empty() || run.get(&to).is_some_and(|s| s.meets(at, at + len)) {
            runs.push(Vec::new());
            run.clear();
        }
        run.entry(to).or_default().add(at, at + len, &mut scratch);
        if let Some(last) = runs.last_mut() {
            last.push(i);
        }
    }
    runs
}

#[test]
fn ordered_copies_preserve_interleaved_destinations_and_reject_ambiguity() {
    let mut batch: Vec<_> = (0..128u64).map(|i| ((i % 8) as usize, i / 8 * 4, 4)).collect();
    let check = |batch: &[(usize, u64, u64)], ordered| {
        let items: Vec<_> = batch.iter().enumerate()
            .map(|(i, &(id, at, len))| (id, at, at.saturating_add(len), i as u32))
            .collect();
        assert_eq!(ordered_copies(&items), ordered);
        assert_eq!(copy_runs_core(batch.len(), |i| batch[i]), copy_runs_ref(batch));
    };
    check(&batch, true);
    for tail in [(0, 63, 4), (0, 0, 4), (8, 64, 4), (0, 64, 0)] {
        batch.push(tail);
        check(&batch, false);
        batch.pop();
    }
    assert!(!ordered_copies(&[(0, u64::MAX - 1, u64::MAX, 0)]));
}

#[test]
fn copy_runs_matches_reference_fuzz() {
    let mut seed: u64 = 0x1234_5678_9ABC_DEF0;
    let mut next = || -> u64 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let fixed: Vec<Vec<(usize, u64, u64)>> = vec![
        vec![],
        vec![(1, 0, 16)],
        vec![(1, 0, 20), (1, 0, 10), (1, 10, 10)],
        vec![(1, 5, 10), (1, 0, 10), (1, 10, 10)],
        vec![(1, 0, 10), (1, 10, 10), (1, 5, 10)],
        vec![(1, 5, 0), (1, 0, 5), (1, 5, 10)],
        vec![(1, 0, 5), (1, 5, 0), (1, 5, 10)],
        vec![(1, 0, 10), (2, 0, 10), (1, 0, 10), (3, 0, 10)],
    ];
    for case in &fixed {
        let expected = copy_runs_ref(case);
        let actual = copy_runs_core(case.len(), |i| case[i]);
        assert_eq!(actual, expected, "fixed case failed: {case:?}");
    }
    for _ in 0..2000 {
        let n = (next() % 40) as usize;
        let bufs = 1 + (next() % 5) as usize;
        let max_off = 1 + (next() % 64);
        let mut case = Vec::with_capacity(n);
        for _ in 0..n {
            let to = 1 + (next() as usize % bufs);
            let at = next() % max_off;
            let len = if next() % 20 == 0 { 0 } else { 1 + (next() % 16) };
            case.push((to, at, len));
        }
        let expected = copy_runs_ref(&case);
        let actual = copy_runs_core(case.len(), |i| case[i]);
        assert_eq!(actual, expected, "fuzz case failed: {case:?}");
    }
}

#[test]
fn plan_copy_waves_collapses_disjoint_overlapping_pairs_to_one_wave() {
    let mut batch: Vec<copy_stream::Info> = Vec::with_capacity(1000);
    for k in 0..500u64 {
        let base = k * 64;
        batch.push((1, 10, base, base, 32, 0));
        batch.push((1, 11, base + 16, base + 16, 32, 0));
    }
    let mut waves = Vec::new();
    plan_copy_waves_core(batch.len(), |i| batch[i], &mut waves, 16);
    assert_eq!(waves.len(), 1, "500 disjoint overlapping pairs should collapse to 1 wave");
    assert_eq!(waves[0].len(), 1000);
}

#[test]
fn plan_copy_waves_byte_exact_and_disjoint_fuzz() {
    let mut seed: u64 = 0xCAFE_BABE_1337_D00D;
    let mut next = || -> u64 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut waves = Vec::new();
    for trial in 0..4000usize {
        let n = (next() % 48) as usize;
        let bufs = 1 + (next() % 4) as usize;
        let max_off = 1 + (next() % 80);
        let mut case: Vec<copy_stream::Info> = Vec::with_capacity(n);
        let mut src_data: Vec<Vec<u8>> = Vec::with_capacity(n);
        for i in 0..n {
            let dst = 1 + (next() as usize % bufs);
            let src = 100 + (next() as usize % 3);
            let at = next() % max_off;
            let off = next() % 32;
            let len = if next() % 16 == 0 {
                0
            } else if trial % 10 == 0 && i == 0 {
                // Pathological large base write punctured by many small writes
                40 + (next() % 40)
            } else {
                1 + (next() % 20)
            };
            let class = (next() as usize) % COPY_CLASSES;
            case.push((dst, src, at, off, len, class));
            let mut bytes = vec![0u8; (off + len) as usize];
            for (j, b) in bytes.iter_mut().enumerate() {
                *b = ((i as u64).wrapping_mul(31).wrapping_add(j as u64) & 0xFF) as u8;
            }
            src_data.push(bytes);
        }

        // Reference: sequential execution
        let buf_len = (max_off + 96) as usize;
        let mut expected = vec![vec![0xAAu8; buf_len]; bufs + 1];
        for (i, &(dst, _, at, off, len, _)) in case.iter().enumerate() {
            if len == 0 {
                continue;
            }
            let s = &src_data[i][off as usize..(off + len) as usize];
            expected[dst][at as usize..(at + len) as usize].copy_from_slice(s);
        }

        // Test both default clipping (slack=16) and forced overflow wave leveling (slack=0).
        for slack in [16usize, 0usize] {
            plan_copy_waves_core(case.len(), |i| case[i], &mut waves, slack);
            let mut actual = vec![vec![0xAAu8; buf_len]; bufs + 1];
            for wave in &waves {
                // Verify intra-wave destination disjointness!
                let mut written = vec![vec![false; buf_len]; bufs + 1];
                for op in wave {
                    assert!(op.len > 0);
                    let orig = case[op.idx as usize];
                    assert_eq!((op.dst, op.src, op.class as usize), (orig.0, orig.1, orig.5));
                    let s = &src_data[op.idx as usize][op.offset as usize..(op.offset + op.len) as usize];
                    for k in 0..op.len as usize {
                        let pos = op.at as usize + k;
                        assert!(
                            !written[op.dst][pos],
                            "intra-wave overlap at dst={} pos={} (slack={slack}, trial={trial})",
                            op.dst, pos
                        );
                        written[op.dst][pos] = true;
                        actual[op.dst][pos] = s[k];
                    }
                }
            }
            assert_eq!(actual, expected, "byte mismatch (slack={slack}, trial={trial}, case={case:?})");
        }
    }
}
