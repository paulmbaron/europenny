//! Which extra booking pays which empty slot of a series.
//!
//! An extra booking (a second booking of about the same amount in one slot)
//! may pay an empty slot between the series' first and latest booking: as a
//! catch-up one or two slots after it, or in advance one slot before it.
//! Empty slots and extras are matched together: as many slots as possible
//! are paid, each extra pays at most one. Among the matchings that pay that
//! many, the oldest slot chooses first, and each slot prefers a catch-up in
//! the next slot, then in the one after, then a payment in advance.
//!
//! **Doubt.** When the extra and another booking of about its amount in the
//! same slot each name the same month in their purpose ([`crate::period`]),
//! they may be one payment made twice, so counting the extra for an empty
//! slot is a guess ([`Doubt`]). Which month it is, and how it relates to the
//! slot, is not judged. A month that also stands in bookings of the series
//! in other slots says nothing about one payment and is ignored. Among the
//! matchings that pay as many slots, one that uses the fewest extras in
//! doubt is taken, before the preferences above.

use crate::assess::{Allocated, Doubt};
use crate::date::Date;
use crate::findings::slot_expected;
use crate::period::shown;
use crate::recurring::{Occurrence, Series};

/// An extra booking of a series.
struct Extra {
    id: String,
    date: Date,
    slot: i64,
    doubt: Option<Doubt>,
}

/// The doubt about the extra `o` of `s`: another booking `alike` in its slot
/// names the same month, and no booking in another slot does.
fn doubt(s: &Series, o: &Occurrence, alike: &dyn Fn(&Occurrence) -> bool) -> Option<Doubt> {
    let month = o.names?;
    let mut same = s.occurrences.iter().filter(|p| p.names == Some(month));
    if same.clone().any(|p| p.slot != o.slot) {
        return None;
    }
    same.find(|p| p.transaction_id != o.transaction_id && alike(p))
        .map(|p| Doubt {
            month: shown(month),
            other: p.date,
        })
}

/// The extra bookings of every slot: those of about the primary's amount.
fn extras(s: &Series) -> Vec<Extra> {
    s.occurrences
        .iter()
        .filter(|o| !o.primary)
        .filter_map(|o| {
            let p = s
                .occurrences
                .iter()
                .find(|p| p.primary && p.slot == o.slot)?;
            let alike = |x: &Occurrence| {
                !s.amount_kind
                    .differs(x.amount_minor, p.amount_minor, p.amount_minor)
            };
            alike(o).then(|| Extra {
                id: o.transaction_id.clone(),
                date: o.date,
                slot: o.slot,
                doubt: doubt(s, o, &alike),
            })
        })
        .collect()
}

/// Extra bookings matched to the empty slots between the first and the
/// latest booking (see the module). A slot that is not expected
/// (`not_expected`: skipped once, set not applicable, its account closed)
/// takes no booking, so an extra booking beside it stays a duplicate. Pure:
/// the same answers give the same allocation whatever came first.
pub(crate) fn allocate(s: &Series, not_expected: &dyn Fn(i64) -> bool) -> Vec<(i64, Allocated)> {
    let extras = &extras(s);
    if extras.is_empty() {
        return Vec::new();
    }
    let gaps: Vec<i64> = ((s.first_slot() + 1)..s.last_slot())
        .filter(|k| !s.occurrences.iter().any(|o| o.slot == *k) && !not_expected(*k))
        .collect();
    let options: Vec<Vec<usize>> = gaps
        .iter()
        .map(|k| {
            [k + 1, k + 2, k - 1]
                .into_iter()
                .flat_map(|j| (0..extras.len()).filter(move |e| extras[*e].slot == j))
                .collect()
        })
        .collect();
    let doubted: Vec<bool> = extras.iter().map(|e| e.doubt.is_some()).collect();
    gaps.iter()
        .zip(match_gaps(options, &doubted))
        .filter_map(|(k, e)| {
            let e = extras.get(e?)?;
            Some((
                *k,
                Allocated {
                    booking: e.id.clone(),
                    booked_on: e.date,
                    pays: slot_expected(s, *k),
                    catch_up: e.slot > *k,
                    doubt: e.doubt.clone(),
                },
            ))
        })
        .collect()
}

/// For every gap the extra that pays it. `options` holds per gap the extras
/// that may pay it, the preferred first; `doubted` marks the extras in doubt.
/// Gaps are settled in order, each with its first option that keeps the most
/// gaps paid with the fewest extras in doubt.
fn match_gaps(mut options: Vec<Vec<usize>>, doubted: &[bool]) -> Vec<Option<usize>> {
    // The most gaps paid, and the most paid without a doubt: any matching
    // without a doubt extends to one that pays the most.
    let size = |options: &[Vec<usize>]| {
        let certain: Vec<Vec<usize>> = options
            .iter()
            .map(|o| o.iter().copied().filter(|e| !doubted[*e]).collect())
            .collect();
        (matching_size(options), matching_size(&certain))
    };
    let most = size(&options);
    for gap in 0..options.len() {
        let pick = options[gap].clone().into_iter().find_map(|extra| {
            let trial = settle(&options, gap, extra);
            (size(&trial) == most).then_some(trial)
        });
        if let Some(settled) = pick {
            options = settled;
        }
    }
    options.iter().map(|o| o.first().copied()).collect()
}

/// `options` with `gap` paid by `extra`: its only option, and nobody else's.
fn settle(options: &[Vec<usize>], gap: usize, extra: usize) -> Vec<Vec<usize>> {
    options
        .iter()
        .enumerate()
        .map(|(i, o)| {
            if i == gap {
                vec![extra]
            } else {
                o.iter().copied().filter(|e| *e != extra).collect()
            }
        })
        .collect()
}

/// The largest number of gaps that can be paid at once (augmenting paths).
fn matching_size(options: &[Vec<usize>]) -> usize {
    let extras = options.iter().flatten().max().map_or(0, |e| e + 1);
    let mut paid_by: Vec<Option<usize>> = vec![None; extras];
    (0..options.len())
        .filter(|gap| augment(options, *gap, &mut vec![false; extras], &mut paid_by))
        .count()
}

/// Find an extra for `gap`, moving gaps already served when that frees one.
fn augment(
    options: &[Vec<usize>],
    gap: usize,
    tried: &mut [bool],
    paid_by: &mut [Option<usize>],
) -> bool {
    for &extra in &options[gap] {
        if std::mem::replace(&mut tried[extra], true) {
            continue;
        }
        let free = match paid_by[extra] {
            None => true,
            Some(other) => augment(options, other, tried, paid_by),
        };
        if free {
            paid_by[extra] = Some(gap);
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{monthly, refs, series};

    /// A monthly series with `counts[i]` bookings in its `i`-th slot; the
    /// `n`-th booking of slot `i` has the id `<i>.<n>`.
    fn with_counts(counts: &[usize]) -> Series {
        let txns = series(
            &refs(&monthly(2026, 1, 1, 4)),
            -90_000,
            "Vermietung Beispielhof",
            "DE00123400000000000001",
        );
        let mut s = crate::detect_series(&txns).series.remove(0);
        let base = s.first_slot();
        let model = s.occurrences[0].clone();
        s.occurrences.clear();
        for (i, n) in counts.iter().enumerate() {
            for j in 0..*n {
                let mut o = model.clone();
                o.transaction_id = format!("{i}.{j}");
                o.slot = base + i64::try_from(i).unwrap();
                o.primary = j == 0;
                s.occurrences.push(o);
            }
        }
        s
    }

    /// (gap, booking) pairs, slots counted from the first.
    fn pairs(counts: &[usize], skip: &[i64]) -> Vec<(i64, String)> {
        let s = with_counts(counts);
        let base = s.first_slot();
        allocate(&s, &|k| skip.contains(&(k - base)))
            .into_iter()
            .map(|(k, a)| (k - base, a.booking))
            .collect()
    }

    fn named(p: &[(i64, &str)]) -> Vec<(i64, String)> {
        p.iter().map(|(k, b)| (*k, (*b).to_string())).collect()
    }

    #[test]
    fn gaps_and_extras_are_matched_together() {
        // The reported case: extras in slots 0 and 2, gaps in 1 and 3.
        assert_eq!(
            pairs(&[1, 2, 0, 2, 0, 1], &[]),
            named(&[(2, "1.1"), (4, "3.1")])
        );
        // Several extras in one slot pay the gaps around it.
        assert_eq!(
            pairs(&[1, 0, 0, 4, 0, 1], &[]),
            named(&[(1, "3.1"), (2, "3.2"), (4, "3.3")])
        );
        // One more extra than gaps: the rest stays unused.
        assert_eq!(pairs(&[1, 0, 3, 1], &[]), named(&[(1, "2.1")]));
        // A run of gaps longer than the rules reach: the ends are paid.
        assert_eq!(
            pairs(&[1, 2, 0, 0, 0, 0, 0, 3, 1], &[]),
            named(&[(2, "1.1"), (5, "7.1"), (6, "7.2")])
        );
        // Not all can be paid: the oldest is.
        assert_eq!(pairs(&[1, 0, 0, 2, 1], &[]), named(&[(1, "3.1")]));
        // A chain: every gap moves one extra back.
        assert_eq!(
            pairs(&[1, 2, 0, 2, 0, 2, 0, 2, 0, 1], &[]),
            named(&[(2, "1.1"), (4, "3.1"), (6, "5.1"), (8, "7.1")])
        );
    }

    #[test]
    fn a_slot_that_is_not_expected_takes_no_booking() {
        assert_eq!(
            pairs(&[1, 2, 0, 2, 0, 1], &[4]),
            named(&[(2, "3.1")]),
            "slot 2 keeps its catch-up"
        );
        assert!(pairs(&[1, 0, 2, 1], &[1]).is_empty());
    }

    #[test]
    fn extras_in_doubt_are_used_only_when_as_many_gaps_need_them() {
        let both = vec![vec![0, 1]];
        assert_eq!(match_gaps(both.clone(), &[false, false]), [Some(0)]);
        assert_eq!(match_gaps(both, &[true, false]), [Some(1)]);
        // The older gap gives up its first choice for it, the newer keeps.
        let two = vec![vec![0, 1], vec![1, 2]];
        assert_eq!(match_gaps(two, &[true, false, false]), [Some(1), Some(2)]);
        // As many gaps as possible comes first.
        let need = vec![vec![0, 1], vec![1]];
        assert_eq!(match_gaps(need, &[true, false]), [Some(0), Some(1)]);
    }

    /// The most gaps that can be paid, by trying everything.
    fn brute(gaps: &[i64], left: &mut Vec<usize>) -> usize {
        let Some((k, rest)) = gaps.split_first() else {
            return 0;
        };
        let mut best = brute(rest, left);
        for j in [k + 1, k + 2, k - 1] {
            let j = usize::try_from(j).unwrap();
            if left.get(j).is_some_and(|n| *n > 0) {
                left[j] -= 1;
                best = best.max(1 + brute(rest, left));
                left[j] += 1;
            }
        }
        best
    }

    /// The pass this replaced: each gap in order takes its first free extra.
    fn greedy(counts: &[usize], gaps: &[i64]) -> Vec<(i64, String)> {
        let mut used = vec![0; counts.len()];
        let mut out = Vec::new();
        for k in gaps {
            for j in [k + 1, k + 2, k - 1] {
                let j = usize::try_from(j).unwrap();
                if counts.get(j).is_some_and(|n| *n > used[j] + 1) {
                    used[j] += 1;
                    out.push((*k, format!("{j}.{}", used[j])));
                    break;
                }
            }
        }
        out
    }

    /// Every series of eight slots with up to three bookings in the six
    /// inner ones and up to two in the first: the number of paid gaps is
    /// the largest possible, no booking is used twice, and where the pass
    /// in order paid every gap the result is the same.
    #[test]
    fn the_number_of_paid_gaps_is_the_largest_possible() {
        for first in 1..=2usize {
            for code in 0..4usize.pow(6) {
                let mut counts = vec![first];
                counts.extend((0..6).map(|i| code / 4usize.pow(i) % 4));
                counts.push(1);
                let gaps: Vec<i64> = (1..7).filter(|k| counts[*k as usize] == 0).collect();
                let got = pairs(&counts, &[]);
                let mut left: Vec<usize> = counts.iter().map(|n| n.saturating_sub(1)).collect();
                assert_eq!(got.len(), brute(&gaps, &mut left), "{counts:?}: {got:?}");
                let mut used: Vec<&String> = got.iter().map(|p| &p.1).collect();
                used.sort();
                used.dedup();
                assert_eq!(used.len(), got.len(), "{counts:?}: {got:?}");
                let before = greedy(&counts, &gaps);
                if before.len() == gaps.len() {
                    assert_eq!(got, before, "{counts:?}");
                }
            }
        }
    }
}
