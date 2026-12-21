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
//! For a monthly series the purpose of a booking may name the month it pays
//! ([`crate::period`]). An extra that names the month of the empty slot is
//! preferred for it, as long as as many slots are paid. An extra that names
//! another month may still be allocated, but is marked `contradicted`: a
//! guess the person is asked about. When one of two bookings in a slot names
//! that slot's month and the other does not, the other is the extra. The
//! names are not used at all when more of the series' ordinary bookings
//! name another month than their own (rent paid ahead at the end of the
//! month before, a contract's start in every purpose).

use std::collections::BTreeMap;

use crate::assess::Allocated;
use crate::date::Date;
use crate::findings::slot_expected;
use crate::period::shown;
use crate::recurring::{Occurrence, Series};

/// An extra booking of a series.
struct Extra {
    id: String,
    date: Date,
    slot: i64,
    /// The month its purpose names, when names are used.
    names: Option<i64>,
}

/// The month slot `k` of a monthly series pays, as a month index.
fn month_of(s: &Series, k: i64) -> i64 {
    s.slot_date(k).month_index()
}

/// Whether the months the purposes name can be used: of the bookings that
/// are alone in their slot, no more name another month than their own.
fn names_are_usable(s: &Series) -> bool {
    let (mut own, mut other) = (0, 0);
    for o in &s.occurrences {
        let alone = s.occurrences.iter().filter(|p| p.slot == o.slot).count() == 1;
        match o.names {
            Some(n) if alone && n == month_of(s, o.slot) => own += 1,
            Some(_) if alone => other += 1,
            _ => {}
        }
    }
    own >= other
}

/// The extra bookings of every slot: those of about the primary's amount,
/// without the one that pays the slot itself. That is the primary, unless
/// its purpose names another month and another booking's does not.
fn extras(s: &Series) -> Vec<Extra> {
    let mut slots: BTreeMap<i64, Vec<&Occurrence>> = BTreeMap::new();
    for o in &s.occurrences {
        slots.entry(o.slot).or_default().push(o);
    }
    slots.retain(|_, occ| occ.len() > 1);
    if slots.is_empty() {
        return Vec::new();
    }
    let usable = names_are_usable(s);
    let names = |o: &Occurrence| o.names.filter(|_| usable);
    let mut out = Vec::new();
    for (k, occ) in slots {
        let Some(primary) = occ.iter().find(|o| o.primary) else {
            continue;
        };
        let alike: Vec<&&Occurrence> = occ
            .iter()
            .filter(|o| {
                o.primary
                    || !s.amount_kind.differs(
                        o.amount_minor,
                        primary.amount_minor,
                        primary.amount_minor,
                    )
            })
            .collect();
        // Names this month, names none, names another.
        let rank = |o: &Occurrence| match names(o) {
            Some(n) if n == month_of(s, k) => 0,
            None => 1,
            Some(_) => 2,
        };
        let own = if rank(primary) == 2 {
            alike.iter().min_by_key(|o| (rank(o), !o.primary))
        } else {
            alike.iter().find(|o| o.primary)
        };
        let own = own.map(|o| o.transaction_id.as_str());
        out.extend(
            alike
                .iter()
                .filter(|o| Some(o.transaction_id.as_str()) != own)
                .map(|o| Extra {
                    id: o.transaction_id.clone(),
                    date: o.date,
                    slot: k,
                    names: names(o),
                }),
        );
    }
    out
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
    // The extras whose purpose names the gap's month.
    let named: Vec<Vec<usize>> = gaps
        .iter()
        .zip(&options)
        .map(|(k, o)| {
            o.iter()
                .copied()
                .filter(|e| extras[*e].names == Some(month_of(s, *k)))
                .collect()
        })
        .collect();
    gaps.iter()
        .zip(match_gaps(options, &named))
        .filter_map(|(k, e)| {
            let e = extras.get(e?)?;
            Some((
                *k,
                Allocated {
                    booking: e.id.clone(),
                    booked_on: e.date,
                    pays: slot_expected(s, *k),
                    catch_up: e.slot > *k,
                    reference_names: e.names.map(shown),
                    contradicted: e.names.is_some_and(|n| n != month_of(s, *k)),
                },
            ))
        })
        .collect()
}

/// For every gap the extra that pays it. `options` holds per gap the extras
/// that may pay it, the preferred first. The number of paid gaps is the
/// largest possible; gaps are settled in order, first those with an extra in
/// `named` (options that name the gap), then all, each with its first option
/// that keeps that number reachable.
fn match_gaps(mut options: Vec<Vec<usize>>, named: &[Vec<usize>]) -> Vec<Option<usize>> {
    let most = matching_size(&options);
    for only_named in [true, false] {
        for gap in 0..options.len() {
            let pick = options[gap]
                .iter()
                .filter(|e| !only_named || named[gap].contains(e))
                .find_map(|extra| {
                    let trial = settle(&options, gap, *extra);
                    (matching_size(&trial) == most).then_some(trial)
                });
            if let Some(settled) = pick {
                options = settled;
            }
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
    fn a_named_gap_is_preferred_only_while_as_many_are_paid() {
        // Without a name the first option, with one the named.
        let both = vec![vec![0, 1], vec![1, 0]];
        assert_eq!(
            match_gaps(both.clone(), &[vec![], vec![]]),
            [Some(0), Some(1)]
        );
        assert_eq!(match_gaps(both, &[vec![1], vec![]]), [Some(1), Some(0)]);
        // Extra 0 names the first gap but is the only one for the second.
        let options = vec![vec![0, 1], vec![0]];
        assert_eq!(match_gaps(options, &[vec![0], vec![]]), [Some(1), Some(0)]);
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
