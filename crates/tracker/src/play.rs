use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::ops::Range;

use crate::lengths::Length;

pub(crate) const ROUNDS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Begins {
    Already { lane: Option<usize>, from: i64 },
    OnceAll { done: Vec<usize>, at: i64 },
    OnceAny { done: Vec<usize>, at: Option<i64> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pause {
    pub(crate) until: i64,
    pub(crate) is_for_a_level: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lane {
    pub(crate) free_at: i64,
    pub(crate) paused: Option<Pause>,
}

impl Lane {
    fn claims(&self, work: &Work, at: i64) -> bool {
        !work.is_new
            || self.paused.is_none_or(|pause| {
                at >= pause.until || (pause.is_for_a_level && work.starts_past_a_pause)
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Work {
    pub(crate) seed: u64,
    pub(crate) is_new: bool,
    pub(crate) starts_past_a_pause: bool,
    pub(crate) was_started: bool,
    pub(crate) begins: Begins,
    pub(crate) lanes: Vec<usize>,
    pub(crate) last_claim: Option<i64>,
    pub(crate) lengths: Vec<Length>,
}

impl Work {
    fn is_ready(&self, ends: &[Option<i64>], at: i64) -> bool {
        let is_done = |work: &usize| ends[*work].is_some_and(|end| end <= at);
        match &self.begins {
            Begins::Already { .. } => false,
            Begins::OnceAll { done, at: from } => at >= *from && done.iter().all(is_done),
            Begins::OnceAny { done, at: from } => {
                from.is_some_and(|from| at >= from) || done.iter().any(is_done)
            }
        }
    }

    fn is_claimed_by(&self, place: usize, lane: &Lane, ends: &[Option<i64>], at: i64) -> bool {
        self.lanes.contains(&place)
            && lane.claims(self, at)
            && self.last_claim.is_none_or(|last| at <= last)
            && self.is_ready(ends, at)
    }

    fn drawn(&self) -> Vec<Length> {
        let mut random = SplitMix64(self.seed);
        let mut order: Vec<usize> = (0..ROUNDS).collect();
        for last in (1..order.len()).rev() {
            order.swap(last, random.below(last + 1));
        }
        order
            .into_iter()
            .map(|place| self.lengths[place * self.lengths.len() / ROUNDS])
            .collect()
    }
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        usize::try_from(self.next() % limit as u64).unwrap_or(0)
    }
}

pub(crate) fn play(
    works: &[Work],
    lanes: &[Lane],
    closed: &[Range<i64>],
    now: i64,
) -> Vec<Vec<Option<i64>>> {
    let drawn: Vec<Vec<Length>> = works.iter().map(Work::drawn).collect();
    let mut ends = vec![Vec::with_capacity(ROUNDS); works.len()];
    for round in 0..ROUNDS {
        let lengths: Vec<Length> = drawn.iter().map(|drawn| drawn[round]).collect();
        for (ends, end) in ends
            .iter_mut()
            .zip(play_once(works, &lengths, lanes, closed, now))
        {
            ends.push(end);
        }
    }
    ends
}

fn play_once(
    works: &[Work],
    lengths: &[Length],
    lanes: &[Lane],
    closed: &[Range<i64>],
    now: i64,
) -> Vec<Option<i64>> {
    let mut lanes = lanes.to_vec();
    let mut ends = vec![None; works.len()];
    let mut unclaimed = Vec::new();
    let mut looks = BinaryHeap::from([Reverse(now)]);
    for (index, work) in works.iter().enumerate() {
        match &work.begins {
            Begins::Already { lane, from } => {
                let end = now.max(*from).saturating_add(lengths[index].whole);
                ends[index] = Some(end);
                looks.push(Reverse(end));
                if let Some(lane) = lane {
                    let free_at = &mut lanes[*lane].free_at;
                    *free_at = (*free_at).max(now.saturating_add(lengths[index].on_a_lane));
                }
            }
            Begins::OnceAll { at, .. } => {
                looks.push(Reverse(*at));
                unclaimed.push(index);
            }
            Begins::OnceAny { at, .. } => {
                looks.extend(at.map(Reverse));
                unclaimed.push(index);
            }
        }
    }
    for lane in &lanes {
        looks.push(Reverse(lane.free_at));
        looks.extend(lane.paused.map(|pause| Reverse(pause.until)));
    }
    looks.extend(closed.iter().map(|closed| Reverse(closed.end)));
    while let Some(Reverse(at)) = looks.pop() {
        if unclaimed.is_empty() {
            break;
        }
        while looks.peek() == Some(&Reverse(at)) {
            looks.pop();
        }
        let at = at.max(now);
        let is_closed = closed.iter().any(|closed| closed.contains(&at));
        for (place, lane) in lanes.iter_mut().enumerate() {
            while lane.free_at <= at
                && let Some(next) = unclaimed.iter().position(|index| {
                    let work = &works[*index];
                    (work.was_started || !is_closed) && work.is_claimed_by(place, lane, &ends, at)
                })
            {
                let index = unclaimed.remove(next);
                let end = at.saturating_add(lengths[index].whole);
                lane.free_at = at.saturating_add(lengths[index].on_a_lane);
                ends[index] = Some(end);
                looks.push(Reverse(end));
                looks.push(Reverse(lane.free_at));
            }
        }
    }
    ends
}

pub(crate) fn by_which(mut ends: Vec<Option<i64>>, tenths: usize) -> Option<i64> {
    ends.sort_unstable_by_key(|end| end.unwrap_or(i64::MAX));
    let place = (ends.len() * tenths).div_ceil(10).saturating_sub(1);
    ends.get(place).copied().flatten()
}

#[cfg(test)]
mod tests {
    use super::{Begins, Lane, Pause, ROUNDS, Work, by_which, play, play_once};
    use crate::lengths::Length;

    fn work(begins: Begins, lanes: &[usize]) -> Work {
        Work {
            seed: 1,
            is_new: true,
            starts_past_a_pause: false,
            was_started: false,
            begins,
            lanes: lanes.to_vec(),
            last_claim: None,
            lengths: vec![Length::default()],
        }
    }

    fn at_work_on(lane: Option<usize>) -> Begins {
        Begins::Already { lane, from: 0 }
    }

    fn queued(lanes: &[usize]) -> Work {
        let begins = Begins::OnceAll {
            done: Vec::new(),
            at: 0,
        };
        work(begins, lanes)
    }

    fn free_from(free_at: i64) -> Lane {
        Lane {
            free_at,
            paused: None,
        }
    }

    fn once(works: &[Work], lengths: &[(i64, i64)], lanes: usize) -> Vec<Option<i64>> {
        once_over(works, lengths, &vec![free_from(100); lanes])
    }

    fn once_over(works: &[Work], lengths: &[(i64, i64)], lanes: &[Lane]) -> Vec<Option<i64>> {
        let lengths: Vec<Length> = lengths
            .iter()
            .map(|&(whole, on_a_lane)| Length { whole, on_a_lane })
            .collect();
        play_once(works, &lengths, lanes, &[], 100)
    }

    #[test]
    fn a_lane_is_free_once_the_unit_leaves_it_not_once_the_unit_is_done() {
        let works = [queued(&[0]), queued(&[0])];
        assert_eq!(
            once(&works, &[(50, 10), (20, 20)], 1),
            [Some(150), Some(130)]
        );
    }

    #[test]
    fn a_lane_passes_over_a_unit_until_what_it_needs_is_done() {
        let needs_the_last = work(
            Begins::OnceAll {
                done: vec![2],
                at: 0,
            },
            &[0],
        );
        let works = [needs_the_last, queued(&[0]), queued(&[0])];
        assert_eq!(
            once(&works, &[(5, 5), (10, 10), (20, 20)], 1),
            [Some(135), Some(110), Some(130)]
        );
    }

    #[test]
    fn a_unit_at_work_keeps_its_lane_and_each_unit_goes_to_a_lane_that_takes_it() {
        let at_work = work(at_work_on(Some(0)), &[]);
        let works = [at_work, queued(&[0]), queued(&[1]), queued(&[0, 1])];
        assert_eq!(
            once(&works, &[(40, 30), (10, 10), (5, 5), (7, 7)], 2),
            [Some(140), Some(140), Some(105), Some(112)]
        );
    }

    #[test]
    fn a_paused_lane_resumes_what_waited_but_claims_nothing_new_until_its_pause_ends() {
        let resumed = Work {
            is_new: false,
            ..queued(&[0, 1])
        };
        let paused = Lane {
            free_at: 100,
            paused: Some(Pause {
                until: 500,
                is_for_a_level: true,
            }),
        };
        let works = [queued(&[0]), resumed, queued(&[0, 1])];
        assert_eq!(
            once_over(
                &works,
                &[(10, 10), (20, 20), (30, 30)],
                &[paused, free_from(110)]
            ),
            [Some(510), Some(120), Some(140)]
        );
    }

    #[test]
    fn outside_the_hours_only_what_was_started_is_claimed_and_the_rest_once_they_begin() {
        let started = Work {
            was_started: true,
            ..queued(&[0])
        };
        let works = [queued(&[0]), started, queued(&[0])];
        let lengths = [30, 20, 10].map(|whole| Length {
            whole,
            on_a_lane: whole,
        });
        let closed = [100..500, 520..900];
        assert_eq!(
            play_once(&works, &lengths, &[free_from(100)], &closed, 100),
            [Some(530), Some(120), Some(910)]
        );
    }

    #[test]
    fn a_wait_on_any_of_several_ends_with_the_first() {
        let at_work = |_| work(at_work_on(None), &[]);
        let waits = work(
            Begins::OnceAny {
                done: vec![0, 1],
                at: None,
            },
            &[0],
        );
        let works = [at_work(0), at_work(1), waits];
        assert_eq!(
            once(&works, &[(40, 0), (15, 0), (3, 3)], 1)[2],
            Some(100 + 15 + 3)
        );
    }

    #[test]
    fn a_unit_no_lane_would_claim_in_time_has_no_end_and_neither_has_what_needs_it() {
        let late = Work {
            last_claim: Some(110),
            ..queued(&[0])
        };
        let needs_it = work(
            Begins::OnceAll {
                done: vec![1],
                at: 0,
            },
            &[0],
        );
        let works = [queued(&[0]), late, needs_it];
        assert_eq!(
            once(&works, &[(11, 11), (1, 1), (1, 1)], 1),
            [Some(111), None, None]
        );
    }

    #[test]
    fn each_length_comes_up_equally_often_so_a_unit_claimed_now_has_the_exact_share() {
        let first = Work {
            lengths: (1..=20)
                .map(|n| Length {
                    whole: n,
                    on_a_lane: n,
                })
                .collect(),
            ..queued(&[0])
        };
        let ends = play(&[first], &[free_from(0)], &[], 0).remove(0);
        assert_eq!(ends.len(), ROUNDS);
        assert_eq!(by_which(ends.clone(), 5), Some(10));
        assert_eq!(by_which(ends, 9), Some(18));
    }

    #[test]
    fn a_share_that_reaches_the_rounds_with_no_end_has_no_time() {
        let ends = vec![None, Some(3), Some(1), Some(2)];
        assert_eq!(by_which(ends.clone(), 5), Some(2));
        assert_eq!(by_which(ends, 9), None);
    }
}
