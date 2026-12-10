// Copyright (c) 2001, 2002, 2003, 2004, 2005, 2006, 2007, 2008, 2009, 2010,
// 2011, 2012, 2013, 2014, 2015, 2016, 2017, 2018 Python Software Foundation;
// All Rights Reserved.
// License: docs/porting/vendor/V8-array-sort-PSF-LICENSE.
// Changes: Rust port of Node v26.11.1's V8 array-sort.tq; dense typed slices
// use an index workarray and a final permutation instead of JS object accessors.

//! Pinned V8 TimSort for comparators that can be inconsistent (Date NaN).
//! Keep ordinary Rust stable sort for consistent comparators.

use std::ops::ControlFlow;

const MIN_GALLOP_WINS: usize = 7;
const MIN_RUN_THRESHOLD: usize = 64;
const BINARY_INSERTION_THRESHOLD: usize = 8;

/// Sort a dense typed slice with pinned V8 comparison order and result coercion.
/// NaN and signed zero compare equal; other numbers contribute only their sign.
/// Values stay in place while the comparator runs, as V8 sorts a workarray first.
pub fn js_array_sort<T>(values: &mut [T], mut compare: impl FnMut(&T, &T) -> f64) {
    if values.len() < 2 {
        return;
    }
    let mut order = {
        let mut state = SortState {
            work: (0..values.len()).collect(),
            pending: Vec::new(),
            min_gallop: MIN_GALLOP_WINS,
            compare: |left, right| compare(&values[left], &values[right]),
        };
        state.sort();
        state.work
    };
    for start in 0..order.len() {
        let mut current = start;
        loop {
            let next = order[current];
            order[current] = current;
            if next == start {
                break;
            }
            values.swap(current, next);
            current = next;
        }
    }
}

fn compare_sign(compare: &mut impl FnMut(usize, usize) -> f64, left: usize, right: usize) -> i8 {
    let result = compare(left, right);
    if result < 0.0 {
        -1
    } else if result > 0.0 {
        1
    } else {
        0
    }
}

#[derive(Clone, Copy)]
struct Run {
    base: usize,
    length: usize,
}

struct MergeCursor<I> {
    destination: I,
    cursor_temp: I,
    cursor_other: I,
    length_a: usize,
    length_b: usize,
}

struct SortState<C> {
    work: Vec<usize>,
    pending: Vec<Run>,
    min_gallop: usize,
    compare: C,
}

impl<C: FnMut(usize, usize) -> f64> SortState<C> {
    fn sort(&mut self) {
        let length = self.work.len();
        if length < BINARY_INSERTION_THRESHOLD {
            self.binary_insertion_sort(0, 0, length);
            return;
        }
        let min_run = compute_min_run(length);
        let mut remaining = length;
        let mut low = 0;
        while remaining != 0 {
            let mut run_length = self.count_and_make_run(low, low + remaining);
            if run_length < min_run {
                let forced = min_run.min(remaining);
                self.binary_insertion_sort(low, low + run_length, low + forced);
                run_length = forced;
            }
            self.pending.push(Run {
                base: low,
                length: run_length,
            });
            self.merge_collapse();
            low += run_length;
            remaining -= run_length;
        }
        self.merge_force_collapse();
    }

    fn binary_insertion_sort(&mut self, low: usize, start: usize, high: usize) {
        let start = if low == start { start + 1 } else { start };
        for start in start..high {
            let pivot = self.work[start];
            let mut left = low;
            let mut right = start;
            while left < right {
                let middle = left + ((right - left) >> 1);
                if compare_sign(&mut self.compare, pivot, self.work[middle]) < 0 {
                    right = middle;
                } else {
                    left = middle + 1;
                }
            }
            self.work.copy_within(left..start, left + 1);
            self.work[left] = pivot;
        }
    }

    fn count_and_make_run(&mut self, low: usize, high: usize) -> usize {
        if low + 1 == high {
            return 1;
        }
        let mut run_length = 2;
        let mut previous = self.work[low + 1];
        let descending = compare_sign(&mut self.compare, previous, self.work[low]) < 0;
        for index in low + 2..high {
            let current = self.work[index];
            let order = compare_sign(&mut self.compare, current, previous);
            if (descending && order >= 0) || (!descending && order < 0) {
                break;
            }
            previous = current;
            run_length += 1;
        }
        if descending {
            self.work[low..low + run_length].reverse();
        }
        run_length
    }

    fn invariant_established(&self, run: usize) -> bool {
        run < 2 || self.pending[run - 2].length > self.pending[run - 1].length + self.pending[run].length
    }

    fn merge_collapse(&mut self) {
        while self.pending.len() > 1 {
            let mut run = self.pending.len() - 2;
            if !self.invariant_established(run + 1) || !self.invariant_established(run) {
                if self.pending[run - 1].length < self.pending[run + 1].length {
                    run -= 1;
                }
                self.merge_at(run);
            } else if self.pending[run].length <= self.pending[run + 1].length {
                self.merge_at(run);
            } else {
                break;
            }
        }
    }

    fn merge_force_collapse(&mut self) {
        while self.pending.len() > 1 {
            let mut run = self.pending.len() - 2;
            if run > 0 && self.pending[run - 1].length < self.pending[run + 1].length {
                run -= 1;
            }
            self.merge_at(run);
        }
    }

    fn merge_at(&mut self, run: usize) {
        let Run {
            base: mut base_a,
            length: mut length_a,
        } = self.pending[run];
        let Run {
            base: base_b,
            length: mut length_b,
        } = self.pending[run + 1];
        self.pending[run].length = length_a + length_b;
        self.pending.remove(run + 1);
        let key_right = self.work[base_b];
        let skipped = gallop_right(&self.work, key_right, base_a, length_a, 0, &mut self.compare);
        base_a += skipped;
        length_a -= skipped;
        if length_a == 0 {
            return;
        }
        let key_left = self.work[base_a + length_a - 1];
        length_b = gallop_left(&self.work, key_left, base_b, length_b, length_b - 1, &mut self.compare);
        if length_b == 0 {
            return;
        }
        if length_a <= length_b {
            self.merge_low(base_a, length_a, base_b, length_b);
        } else {
            self.merge_high(base_a, length_a, base_b, length_b);
        }
    }

    fn merge_low(&mut self, base_a: usize, length_a: usize, base_b: usize, length_b: usize) {
        let temp = self.work[base_a..base_a + length_a].to_vec();
        self.work[base_a] = self.work[base_b];
        let mut cursor = MergeCursor {
            destination: base_a + 1,
            cursor_temp: 0,
            cursor_other: base_b + 1,
            length_a,
            length_b: length_b - 1,
        };
        let copy_b = if cursor.length_b == 0 {
            false
        } else if cursor.length_a == 1 {
            true
        } else {
            self.merge_runs(
                &mut cursor,
                |state, cursor| state.merge_low_until_gallop(&temp, cursor),
                |state, cursor| state.gallop_low_once(&temp, cursor),
            )
        };
        self.finish_merge_low(&temp, &cursor, copy_b);
    }

    fn finish_merge_low(&mut self, temp: &[usize], cursor: &MergeCursor<usize>, copy_b: bool) {
        if copy_b {
            self.work.copy_within(
                cursor.cursor_other..cursor.cursor_other + cursor.length_b,
                cursor.destination,
            );
            self.work[cursor.destination + cursor.length_b] = temp[cursor.cursor_temp];
        } else if cursor.length_a > 0 {
            self.work[cursor.destination..cursor.destination + cursor.length_a]
                .copy_from_slice(&temp[cursor.cursor_temp..cursor.cursor_temp + cursor.length_a]);
        }
    }

    fn merge_runs<I>(
        &mut self,
        cursor: &mut MergeCursor<I>,
        mut merge_until_gallop: impl FnMut(&mut Self, &mut MergeCursor<I>) -> ControlFlow<bool>,
        mut gallop_once: impl FnMut(&mut Self, &mut MergeCursor<I>) -> ControlFlow<bool, (usize, usize)>,
    ) -> bool {
        let mut min_gallop = self.min_gallop;
        loop {
            if let ControlFlow::Break(copy_run) = merge_until_gallop(self, cursor) {
                return copy_run;
            }
            min_gallop += 1;
            loop {
                min_gallop = min_gallop.saturating_sub(1).max(1);
                self.min_gallop = min_gallop;
                match gallop_once(self, cursor) {
                    ControlFlow::Break(copy_run) => return copy_run,
                    ControlFlow::Continue((wins_a, wins_b)) if wins_a < MIN_GALLOP_WINS && wins_b < MIN_GALLOP_WINS => {
                        break;
                    }
                    ControlFlow::Continue(_) => {}
                }
            }
            min_gallop += 1;
            self.min_gallop = min_gallop;
        }
    }

    fn gallop_low_once(
        &mut self,
        temp: &[usize],
        cursor: &mut MergeCursor<usize>,
    ) -> ControlFlow<bool, (usize, usize)> {
        let wins_a = self.gallop_low_temp_run(temp, cursor)?;
        self.take_low_other(cursor)?;
        let wins_b = self.gallop_low_other_run(temp, cursor)?;
        self.take_low_temp(temp, cursor)?;
        ControlFlow::Continue((wins_a, wins_b))
    }

    fn gallop_low_temp_run(&mut self, temp: &[usize], cursor: &mut MergeCursor<usize>) -> ControlFlow<bool, usize> {
        let wins_a = gallop_right(
            temp,
            self.work[cursor.cursor_other],
            cursor.cursor_temp,
            cursor.length_a,
            0,
            &mut self.compare,
        );
        if wins_a > 0 {
            self.work[cursor.destination..cursor.destination + wins_a]
                .copy_from_slice(&temp[cursor.cursor_temp..cursor.cursor_temp + wins_a]);
            cursor.destination += wins_a;
            cursor.cursor_temp += wins_a;
            cursor.length_a -= wins_a;
            if cursor.length_a == 1 {
                return ControlFlow::Break(true);
            }
            if cursor.length_a == 0 {
                return ControlFlow::Break(false);
            }
        }
        ControlFlow::Continue(wins_a)
    }

    fn take_low_other(&mut self, cursor: &mut MergeCursor<usize>) -> ControlFlow<bool> {
        self.work[cursor.destination] = self.work[cursor.cursor_other];
        cursor.destination += 1;
        cursor.cursor_other += 1;
        cursor.length_b -= 1;
        if cursor.length_b == 0 {
            return ControlFlow::Break(false);
        }
        ControlFlow::Continue(())
    }

    fn gallop_low_other_run(&mut self, temp: &[usize], cursor: &mut MergeCursor<usize>) -> ControlFlow<bool, usize> {
        let wins_b = gallop_left(
            &self.work,
            temp[cursor.cursor_temp],
            cursor.cursor_other,
            cursor.length_b,
            0,
            &mut self.compare,
        );
        if wins_b > 0 {
            self.work
                .copy_within(cursor.cursor_other..cursor.cursor_other + wins_b, cursor.destination);
            cursor.destination += wins_b;
            cursor.cursor_other += wins_b;
            cursor.length_b -= wins_b;
            if cursor.length_b == 0 {
                return ControlFlow::Break(false);
            }
        }
        ControlFlow::Continue(wins_b)
    }

    fn take_low_temp(&mut self, temp: &[usize], cursor: &mut MergeCursor<usize>) -> ControlFlow<bool> {
        self.work[cursor.destination] = temp[cursor.cursor_temp];
        cursor.destination += 1;
        cursor.cursor_temp += 1;
        cursor.length_a -= 1;
        if cursor.length_a == 1 {
            return ControlFlow::Break(true);
        }
        ControlFlow::Continue(())
    }

    fn merge_high(&mut self, base_a: usize, length_a: usize, base_b: usize, length_b: usize) {
        let temp = self.work[base_b..base_b + length_b].to_vec();
        let destination = base_b + length_b - 1;
        let cursor_a = base_a + length_a - 1;
        self.work[destination] = self.work[cursor_a];
        let mut cursor = MergeCursor {
            destination: destination as isize - 1,
            cursor_temp: (length_b - 1) as isize,
            cursor_other: cursor_a as isize - 1,
            length_a: length_a - 1,
            length_b,
        };
        let copy_a = if cursor.length_a == 0 {
            false
        } else if cursor.length_b == 1 {
            true
        } else {
            self.merge_runs(
                &mut cursor,
                |state, cursor| state.merge_high_until_gallop(&temp, cursor),
                |state, cursor| state.gallop_high_once(&temp, base_a, cursor),
            )
        };
        self.finish_merge_high(&temp, &cursor, copy_a);
    }

    fn finish_merge_high(&mut self, temp: &[usize], cursor: &MergeCursor<isize>, copy_a: bool) {
        if copy_a {
            self.copy_remaining_high_a(
                temp,
                cursor.destination,
                cursor.cursor_other,
                cursor.cursor_temp,
                cursor.length_a,
            );
        } else if cursor.length_b > 0 {
            let target = (cursor.destination - (cursor.length_b as isize - 1)) as usize;
            self.work[target..target + cursor.length_b].copy_from_slice(&temp[..cursor.length_b]);
        }
    }

    fn gallop_high_once(
        &mut self,
        temp: &[usize],
        base_a: usize,
        cursor: &mut MergeCursor<isize>,
    ) -> ControlFlow<bool, (usize, usize)> {
        let wins_a = self.gallop_high_other_run(temp, base_a, cursor)?;
        self.take_high_temp(temp, cursor)?;
        let wins_b = self.gallop_high_temp_run(temp, cursor)?;
        self.take_high_other(cursor)?;
        ControlFlow::Continue((wins_a, wins_b))
    }

    fn gallop_high_other_run(
        &mut self,
        temp: &[usize],
        base_a: usize,
        cursor: &mut MergeCursor<isize>,
    ) -> ControlFlow<bool, usize> {
        let position = gallop_right(
            &self.work,
            temp[cursor.cursor_temp as usize],
            base_a,
            cursor.length_a,
            cursor.length_a - 1,
            &mut self.compare,
        );
        let wins_a = cursor.length_a - position;
        if wins_a > 0 {
            cursor.destination -= wins_a as isize;
            cursor.cursor_other -= wins_a as isize;
            let source = (cursor.cursor_other + 1) as usize;
            self.work
                .copy_within(source..source + wins_a, (cursor.destination + 1) as usize);
            cursor.length_a -= wins_a;
            if cursor.length_a == 0 {
                return ControlFlow::Break(false);
            }
        }
        ControlFlow::Continue(wins_a)
    }

    fn take_high_temp(&mut self, temp: &[usize], cursor: &mut MergeCursor<isize>) -> ControlFlow<bool> {
        self.work[cursor.destination as usize] = temp[cursor.cursor_temp as usize];
        cursor.destination -= 1;
        cursor.cursor_temp -= 1;
        cursor.length_b -= 1;
        if cursor.length_b == 1 {
            return ControlFlow::Break(true);
        }
        ControlFlow::Continue(())
    }

    fn gallop_high_temp_run(&mut self, temp: &[usize], cursor: &mut MergeCursor<isize>) -> ControlFlow<bool, usize> {
        let position = gallop_left(
            temp,
            self.work[cursor.cursor_other as usize],
            0,
            cursor.length_b,
            cursor.length_b - 1,
            &mut self.compare,
        );
        let wins_b = cursor.length_b - position;
        if wins_b > 0 {
            cursor.destination -= wins_b as isize;
            cursor.cursor_temp -= wins_b as isize;
            let source = (cursor.cursor_temp + 1) as usize;
            let target = (cursor.destination + 1) as usize;
            self.work[target..target + wins_b].copy_from_slice(&temp[source..source + wins_b]);
            cursor.length_b -= wins_b;
            if cursor.length_b == 1 {
                return ControlFlow::Break(true);
            }
            if cursor.length_b == 0 {
                return ControlFlow::Break(false);
            }
        }
        ControlFlow::Continue(wins_b)
    }

    fn take_high_other(&mut self, cursor: &mut MergeCursor<isize>) -> ControlFlow<bool> {
        self.work[cursor.destination as usize] = self.work[cursor.cursor_other as usize];
        cursor.destination -= 1;
        cursor.cursor_other -= 1;
        cursor.length_a -= 1;
        if cursor.length_a == 0 {
            return ControlFlow::Break(false);
        }
        ControlFlow::Continue(())
    }

    fn merge_low_until_gallop(&mut self, temp: &[usize], cursor: &mut MergeCursor<usize>) -> ControlFlow<bool> {
        let mut wins_a = 0;
        let mut wins_b = 0;
        loop {
            let order = compare_sign(
                &mut self.compare,
                self.work[cursor.cursor_other],
                temp[cursor.cursor_temp],
            );
            if order < 0 {
                self.work[cursor.destination] = self.work[cursor.cursor_other];
                cursor.destination += 1;
                cursor.cursor_other += 1;
                wins_b += 1;
                cursor.length_b -= 1;
                wins_a = 0;
                if cursor.length_b == 0 {
                    return ControlFlow::Break(false);
                }
                if wins_b >= self.min_gallop {
                    return ControlFlow::Continue(());
                }
            } else {
                self.work[cursor.destination] = temp[cursor.cursor_temp];
                cursor.destination += 1;
                cursor.cursor_temp += 1;
                wins_a += 1;
                cursor.length_a -= 1;
                wins_b = 0;
                if cursor.length_a == 1 {
                    return ControlFlow::Break(true);
                }
                if wins_a >= self.min_gallop {
                    return ControlFlow::Continue(());
                }
            }
        }
    }

    fn merge_high_until_gallop(&mut self, temp: &[usize], cursor: &mut MergeCursor<isize>) -> ControlFlow<bool> {
        let mut wins_a = 0;
        let mut wins_b = 0;
        loop {
            let order = compare_sign(
                &mut self.compare,
                temp[cursor.cursor_temp as usize],
                self.work[cursor.cursor_other as usize],
            );
            if order < 0 {
                self.work[cursor.destination as usize] = self.work[cursor.cursor_other as usize];
                cursor.destination -= 1;
                cursor.cursor_other -= 1;
                wins_a += 1;
                cursor.length_a -= 1;
                wins_b = 0;
                if cursor.length_a == 0 {
                    return ControlFlow::Break(false);
                }
                if wins_a >= self.min_gallop {
                    return ControlFlow::Continue(());
                }
            } else {
                self.work[cursor.destination as usize] = temp[cursor.cursor_temp as usize];
                cursor.destination -= 1;
                cursor.cursor_temp -= 1;
                wins_b += 1;
                cursor.length_b -= 1;
                wins_a = 0;
                if cursor.length_b == 1 {
                    return ControlFlow::Break(true);
                }
                if wins_b >= self.min_gallop {
                    return ControlFlow::Continue(());
                }
            }
        }
    }

    fn copy_remaining_high_a(
        &mut self,
        temp: &[usize],
        mut destination: isize,
        mut cursor_a: isize,
        cursor_temp: isize,
        length_a: usize,
    ) {
        destination -= length_a as isize;
        cursor_a -= length_a as isize;
        let source = (cursor_a + 1) as usize;
        self.work
            .copy_within(source..source + length_a, (destination + 1) as usize);
        self.work[destination as usize] = temp[cursor_temp as usize];
    }
}

fn compute_min_run(mut length: usize) -> usize {
    let mut shifted_bit = 0;
    while length >= MIN_RUN_THRESHOLD {
        shifted_bit |= length & 1;
        length >>= 1;
    }
    length + shifted_bit
}

fn gallop_left(
    array: &[usize],
    key: usize,
    base: usize,
    length: usize,
    hint: usize,
    compare: &mut impl FnMut(usize, usize) -> f64,
) -> usize {
    gallop(length, hint, |index| {
        compare_sign(compare, array[base + index], key) < 0
    })
}

fn gallop_right(
    array: &[usize],
    key: usize,
    base: usize,
    length: usize,
    hint: usize,
    compare: &mut impl FnMut(usize, usize) -> f64,
) -> usize {
    gallop(length, hint, |index| {
        compare_sign(compare, key, array[base + index]) >= 0
    })
}

fn gallop(length: usize, hint: usize, mut precedes_key: impl FnMut(usize) -> bool) -> usize {
    let hint = hint as isize;
    let (mut lower, mut upper) = if precedes_key(hint as usize) {
        let (last, next) = gallop_offsets(length as isize - hint, |offset| precedes_key((hint + offset) as usize));
        (hint + last, hint + next)
    } else {
        let (last, next) = gallop_offsets(hint + 1, |offset| !precedes_key((hint - offset) as usize));
        (hint - next, hint - last)
    };
    lower += 1;
    while lower < upper {
        let middle = lower + ((upper - lower) >> 1);
        if precedes_key(middle as usize) {
            lower = middle + 1;
        } else {
            upper = middle;
        }
    }
    upper as usize
}

fn gallop_offsets(maximum: isize, mut continues: impl FnMut(isize) -> bool) -> (isize, isize) {
    let mut last = 0;
    let mut offset = 1isize;
    while offset < maximum && continues(offset) {
        last = offset;
        offset = offset.saturating_mul(2).saturating_add(1);
    }
    (last, offset.min(maximum))
}

#[cfg(test)]
mod tests {
    use super::js_array_sort;

    #[test]
    fn merges_overlapping_runs_in_both_directions_without_reordering_equal_keys() {
        for (left, right) in [
            ([0..32, 100..132], [20..52, 80..112]),
            ([0..20, 70..130], [10..34, 80..104]),
        ] {
            let mut values: Vec<_> = left
                .into_iter()
                .chain(right)
                .flatten()
                .enumerate()
                .map(|(index, key)| (key, index))
                .collect();
            let original = values.clone();
            let expected: Vec<_> = (0..132)
                .flat_map(|key| original.iter().copied().filter(move |value| value.0 == key))
                .collect();
            js_array_sort(&mut values, |left, right| f64::from(left.0 - right.0));
            assert_eq!(values, expected);
        }
    }
}
