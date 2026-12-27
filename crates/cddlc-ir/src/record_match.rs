//! Which items of a record array each member holds, when the array's length
//! doesn't say (dgtlrift/cddlc#134).
//!
//! A record (`[kind: uint, ? initiator: bstr, * option: opt]`, RFC 8990) is
//! matched as CDDL matches a group (RFC 8610): in order, greedily, with
//! backtracking. Each member takes as many items as it can, an optional member
//! being present before absent and a repeated one taking its longest run
//! first, as long as every item decodes as its member's type and the rest of
//! the array still matches. The first assignment found is the one.
//!
//! This is the reference for every backend's runtime matcher, which follows it
//! step for step, so that they agree on which member holds which item, and on
//! where a mismatch is reported.

use crate::types::{FieldDef, Occurrence, StructDef, StructEncoding};

/// How many items a member takes: at least `min`, at most `max` when bounded.
/// A required member takes one, an optional one zero or one.
pub fn member_bounds(occ: &Occurrence) -> (u64, Option<u64>) {
    match occ {
        Occurrence::Required => (1, Some(1)),
        Occurrence::Optional => (0, Some(1)),
        Occurrence::ZeroOrMore { .. } => (0, None),
        Occurrence::OneOrMore { .. } => (1, None),
        Occurrence::Bounded { min, max, .. } => (u64::from(*min), max.map(u64::from)),
    }
}

/// Whether a record needs matching by type, as its array's length alone
/// doesn't say which items are whose: it repeats a member beside an optional
/// or another repeated one, or it has more than one optional member
/// (`[a, ? b, c, ? d]` with three items: `b` or `d`; dgtlrift/cddlc#521).
/// Every other record is read by counting.
pub fn record_backtracks(s: &StructDef) -> bool {
    s.encoding == StructEncoding::Array && fields_backtrack(&s.fields)
}

/// [`record_backtracks`] for a record's members.
pub fn fields_backtrack(fields: &[FieldDef]) -> bool {
    let repeated = fields.iter().filter(|f| f.occurrence.is_repeated()).count();
    let optional = fields
        .iter()
        .filter(|f| matches!(f.occurrence, Occurrence::Optional))
        .count();
    repeated > 1 || (repeated == 1 && optional > 0) || optional > 1
}

/// Assigns `n` items to members with these bounds, in order: `Ok` with how
/// many items each member takes, or `Err` with the index of the furthest item
/// no member could take there (`n` when there are too few items).
///
/// `fits(m, i)`: whether item `i` decodes as member `m`'s type. It's asked at
/// most once per pair.
pub fn match_record(
    bounds: &[(u64, Option<u64>)],
    n: u64,
    fits: &mut dyn FnMut(usize, u64) -> bool,
) -> Result<Vec<u64>, u64> {
    // need[m]: the fewest items members m.. take.
    let mut need = vec![0u64; bounds.len() + 1];
    for m in (0..bounds.len()).rev() {
        need[m] = need[m + 1] + bounds[m].0;
    }
    if n < need[0] {
        return Err(n);
    }
    let mut memo = std::collections::HashMap::new();
    let mut fit = |m: usize, i: u64| *memo.entry((m, i)).or_insert_with(|| fits(m, i));
    let mut counts = vec![0u64; bounds.len()];
    let mut stuck = 0u64;
    if step(0, 0, bounds, &need, n, &mut fit, &mut counts, &mut stuck) {
        Ok(counts)
    } else {
        Err(stuck)
    }
}

#[allow(clippy::too_many_arguments)]
fn step(
    m: usize,
    i: u64,
    bounds: &[(u64, Option<u64>)],
    need: &[u64],
    n: u64,
    fit: &mut dyn FnMut(usize, u64) -> bool,
    counts: &mut [u64],
    stuck: &mut u64,
) -> bool {
    if m == bounds.len() {
        if i == n {
            return true;
        }
        // Items are left that no member takes.
        *stuck = (*stuck).max(i);
        return false;
    }
    let (min, max) = bounds[m];
    // Leave enough items for the members after this one.
    let room = n - i - need[m + 1];
    let cap = max.map_or(room, |x| x.min(room));
    let mut run = 0;
    while run < cap && fit(m, i + run) {
        run += 1;
    }
    if run < min {
        *stuck = (*stuck).max(i + run);
        return false;
    }
    for k in (min..=run).rev() {
        counts[m] = k;
        if step(m + 1, i + k, bounds, need, n, fit, counts, stuck) {
            return true;
        }
    }
    false
}
