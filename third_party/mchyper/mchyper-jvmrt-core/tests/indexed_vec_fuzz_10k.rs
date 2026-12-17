//! 10,000-step seeded property fuzzer for `IndexedVec<T>` mutations
//! against a reference `Vec<u16>`, over a tiny key domain (`0..16`)
//! so duplicates are heavy and every index-maintenance bug shows up
//! as a divergence. Every operation's result and the full item order
//! are asserted bit-identical after EVERY step.

use mchyper_core::SplitMix64;
use mchyper_jvmrt_core::IndexedVec;

const STEPS: usize = 10_000;
const DOMAIN: u64 = 16;

fn ref_positions(reference: &[u16], value: u16) -> Vec<usize> {
    reference
        .iter()
        .enumerate()
        .filter_map(|(i, &v)| (v == value).then_some(i))
        .collect()
}

fn run_fuzz(seed: u64) {
    let mut rng = SplitMix64::new(seed);
    let mut indexed: IndexedVec<u16> = IndexedVec::new();
    let mut reference: Vec<u16> = Vec::new();

    for step in 0..STEPS {
        let value = rng.next_below(DOMAIN) as u16;
        // Weight `clear` down (op 11 of 24) so the list usually grows.
        match rng.next_below(24) {
            0..=5 => {
                indexed.push(value);
                reference.push(value);
            }
            6 => {
                assert_eq!(
                    indexed.pop(),
                    reference.pop(),
                    "pop diverged at step {step} (seed {seed:#x})"
                );
            }
            7 | 8 => {
                let index = rng.next_below(reference.len() as u64 + 1) as usize;
                indexed.insert(index, value);
                reference.insert(index, value);
            }
            9 | 10 => {
                if !reference.is_empty() {
                    let index = rng.next_below(reference.len() as u64) as usize;
                    assert_eq!(
                        indexed.remove(index),
                        reference.remove(index),
                        "remove diverged at step {step} (seed {seed:#x})"
                    );
                }
            }
            11 | 12 => {
                if !reference.is_empty() {
                    let index = rng.next_below(reference.len() as u64) as usize;
                    assert_eq!(
                        indexed.swap_remove(index),
                        reference.swap_remove(index),
                        "swap_remove diverged at step {step} (seed {seed:#x})"
                    );
                }
            }
            13 => {
                let expected = reference.iter().position(|&v| v == value);
                if let Some(pos) = expected {
                    reference.remove(pos);
                }
                assert_eq!(
                    indexed.remove_first(&value),
                    expected.is_some(),
                    "remove_first diverged at step {step} (seed {seed:#x})"
                );
            }
            14 => {
                assert_eq!(
                    indexed.contains(&value),
                    reference.contains(&value),
                    "contains diverged at step {step}"
                );
            }
            15 => {
                assert_eq!(
                    indexed.index_of(&value),
                    reference.iter().position(|&v| v == value),
                    "index_of diverged at step {step}"
                );
            }
            16 => {
                assert_eq!(
                    indexed.last_index_of(&value),
                    reference.iter().rposition(|&v| v == value),
                    "last_index_of diverged at step {step}"
                );
            }
            17 | 18 => {
                assert_eq!(
                    indexed.positions_of(&value),
                    ref_positions(&reference, value).as_slice(),
                    "positions_of diverged at step {step}"
                );
            }
            19 => {
                assert_eq!(
                    indexed.count_of(&value),
                    reference.iter().filter(|&&v| v == value).count(),
                    "count_of diverged at step {step}"
                );
            }
            20 => {
                // Cross-check every value in the domain at once.
                for probe in 0..DOMAIN as u16 {
                    assert_eq!(
                        indexed.positions_of(&probe),
                        ref_positions(&reference, probe).as_slice(),
                        "positions_of({probe}) diverged at step {step}"
                    );
                    assert_eq!(
                        indexed.count_of(&probe),
                        reference.iter().filter(|&&v| v == probe).count(),
                        "count_of({probe}) diverged at step {step}"
                    );
                }
            }
            21 => {
                // get()/iter() agreement probe.
                if !reference.is_empty() {
                    let index = rng.next_below(reference.len() as u64) as usize;
                    assert_eq!(
                        indexed.get(index),
                        reference.get(index),
                        "get diverged at step {step}"
                    );
                } else {
                    assert_eq!(indexed.get(0), None);
                }
                assert_eq!(
                    indexed.iter().copied().collect::<Vec<_>>(),
                    reference,
                    "iter diverged at step {step}"
                );
            }
            22 => {
                indexed.clear();
                reference.clear();
            }
            _ => {
                // Pure push weighted in so the list stays populated.
                indexed.push(value);
                reference.push(value);
            }
        }

        // Bit-identical full state after EVERY step.
        assert_eq!(
            indexed.items(),
            reference.as_slice(),
            "items diverged at step {step} (seed {seed:#x})"
        );
        assert_eq!(indexed.len(), reference.len(), "len diverged at step {step}");
        assert_eq!(
            indexed.is_empty(),
            reference.is_empty(),
            "is_empty diverged at step {step}"
        );
    }
}

/// Alternating contains/push/pop/swap_remove/index_of/last_index_of/
/// positions_of pattern against a reference `Vec<u16>` for 10,000
/// steps. The very first `contains` warms the incremental index, so
/// every later step exercises the O(1) warm paths (no rebuilds):
/// any stale or unsorted position shows up as a divergence here.
#[test]
fn alternating_warm_index_10k_bit_identical() {
    let mut rng = SplitMix64::new(0x5A5A_5A5A_10AA_0003);
    let mut indexed: IndexedVec<u16> = IndexedVec::new();
    let mut reference: Vec<u16> = Vec::new();
    let mut pops = 0_u64;
    let mut swap_removes = 0_u64;

    for step in 0..STEPS {
        let value = rng.next_below(DOMAIN) as u16;

        // contains -> (warm) push -> queries, every single step.
        assert_eq!(
            indexed.contains(&value),
            reference.contains(&value),
            "contains pre-push diverged at step {step}"
        );
        indexed.push(value);
        reference.push(value);
        assert_eq!(
            indexed.contains(&value),
            reference.contains(&value),
            "contains post-push diverged at step {step}"
        );
        assert_eq!(
            indexed.index_of(&value),
            reference.iter().position(|&v| v == value),
            "index_of diverged at step {step}"
        );
        assert_eq!(
            indexed.last_index_of(&value),
            reference.iter().rposition(|&v| v == value),
            "last_index_of diverged at step {step}"
        );
        assert_eq!(
            indexed.positions_of(&value),
            ref_positions(&reference, value).as_slice(),
            "positions_of diverged at step {step}"
        );

        // Periodically shrink through the warm pop / swap_remove paths.
        match step % 7 {
            0 => {
                assert_eq!(
                    indexed.pop(),
                    reference.pop(),
                    "warm pop diverged at step {step}"
                );
                pops += 1;
            }
            1 if !reference.is_empty() => {
                let index = rng.next_below(reference.len() as u64) as usize;
                assert_eq!(
                    indexed.swap_remove(index),
                    reference.swap_remove(index),
                    "warm swap_remove diverged at step {step}"
                );
                swap_removes += 1;
            }
            _ => {}
        }

        // Full-domain positions must stay bit-identical and strictly
        // ascending after every mutation, warm path included.
        for probe in 0..DOMAIN as u16 {
            let expected = ref_positions(&reference, probe);
            assert!(
                expected.windows(2).all(|pair| pair[0] < pair[1]),
                "reference positions unsorted at step {step}"
            );
            assert_eq!(
                indexed.positions_of(&probe),
                expected.as_slice(),
                "positions_of({probe}) diverged at step {step}"
            );
            assert_eq!(
                indexed.count_of(&probe),
                expected.len(),
                "count_of({probe}) diverged at step {step}"
            );
            assert_eq!(
                indexed.index_of(&probe),
                expected.first().copied(),
                "index_of({probe}) diverged at step {step}"
            );
            assert_eq!(
                indexed.last_index_of(&probe),
                expected.last().copied(),
                "last_index_of({probe}) diverged at step {step}"
            );
        }
        assert_eq!(
            indexed.items(),
            reference.as_slice(),
            "items diverged at step {step}"
        );
        assert_eq!(indexed.len(), reference.len(), "len diverged at step {step}");
    }

    // Non-zero proof the warm shrink paths actually ran.
    assert!(pops > 0, "warm pop never ran");
    assert!(swap_removes > 0, "warm swap_remove never ran");
    assert!(!reference.is_empty(), "list must end populated");
}

#[test]
fn indexed_vec_fuzz_10k_seed_8849_0001() {
    run_fuzz(0x8849_0001);
}

#[test]
fn indexed_vec_fuzz_10k_seed_0c49_0002() {
    run_fuzz(0x0C49_0002);
}
