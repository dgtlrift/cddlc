//! `match_record`: which items of a record each member takes when the array's
//! length doesn't say (dgtlrift/cddlc#134). Items here are kinds ('u' a uint,
//! 't' text, 'a' an array), and a member fits an item of its own kind.

use cddlc_ir::match_record;

const REQ: (u64, Option<u64>) = (1, Some(1));
const OPT: (u64, Option<u64>) = (0, Some(1));
const STAR: (u64, Option<u64>) = (0, None);
const PLUS: (u64, Option<u64>) = (1, None);

/// Matches `items` against members of these kinds and bounds.
fn run(members: &[(char, (u64, Option<u64>))], items: &str) -> Result<Vec<u64>, u64> {
    let items: Vec<char> = items.chars().collect();
    let bounds: Vec<_> = members.iter().map(|m| m.1).collect();
    let mut asked = std::collections::HashSet::new();
    match_record(&bounds, items.len() as u64, &mut |m, i| {
        assert!(
            asked.insert((m, i)),
            "asked twice about member {m}, item {i}"
        );
        members[m].0 == '*' || members[m].0 == items[i as usize]
    })
}

#[test]
fn rfc8990_message_structure() {
    // [MESSAGE_TYPE: uint, session-id: uint, ? initiator: tstr, * option: array]
    let m = [('u', REQ), ('u', REQ), ('t', OPT), ('a', STAR)];
    assert_eq!(run(&m, "uut"), Ok(vec![1, 1, 1, 0]));
    assert_eq!(run(&m, "uutaa"), Ok(vec![1, 1, 1, 2]));
    assert_eq!(run(&m, "uuaa"), Ok(vec![1, 1, 0, 2]));
    assert_eq!(run(&m, "uu"), Ok(vec![1, 1, 0, 0]));
}

#[test]
fn an_optional_member_takes_an_item_that_fits() {
    // Where the types overlap, the optional member takes the item.
    let m = [('u', OPT), ('u', STAR)];
    assert_eq!(run(&m, "uuu"), Ok(vec![1, 2]));
    assert_eq!(run(&m, ""), Ok(vec![0, 0]));
}

#[test]
fn the_rest_must_still_match() {
    // `[? a: tstr, b: tstr, * c: uint]` given ["x", 1]: `a` can't take "x",
    // as `b` would get 1.
    let m = [('t', OPT), ('t', REQ), ('u', STAR)];
    assert_eq!(run(&m, "tu"), Ok(vec![0, 1, 1]));
    assert_eq!(run(&m, "ttu"), Ok(vec![1, 1, 1]));
}

#[test]
fn a_repeated_member_backs_off_for_the_members_after_it() {
    // `[* a: uint, ? b: uint, c: uint]`
    let m = [('u', STAR), ('u', OPT), ('u', REQ)];
    assert_eq!(run(&m, "uuu"), Ok(vec![2, 0, 1]));
    assert_eq!(run(&m, "u"), Ok(vec![0, 0, 1]));
}

#[test]
fn two_repeated_members() {
    // `[* a: uint, sep: tstr, + b: uint]`
    let m = [('u', STAR), ('t', REQ), ('u', PLUS)];
    assert_eq!(run(&m, "uutu"), Ok(vec![2, 1, 1]));
    assert_eq!(run(&m, "tuu"), Ok(vec![0, 1, 2]));
}

#[test]
fn bounds_are_kept() {
    // `[1*2 a: uint, * b: uint]`: `a` takes two at most.
    let m = [('u', (1, Some(2))), ('u', STAR)];
    assert_eq!(run(&m, "uuuu"), Ok(vec![2, 2]));
    assert_eq!(run(&m, "u"), Ok(vec![1, 0]));
}

#[test]
fn too_few_items() {
    let m = [('u', REQ), ('t', OPT), ('u', PLUS)];
    assert_eq!(run(&m, "u"), Err(1));
    assert_eq!(run(&m, ""), Err(0));
}

#[test]
fn the_furthest_item_no_member_takes() {
    // `[kind: uint, ? initiator: tstr, * option: array]` given [1, "x", 2]:
    // nothing takes the 2.
    let m = [('u', REQ), ('t', OPT), ('a', STAR)];
    assert_eq!(run(&m, "utu"), Err(2));
    // A required member that doesn't fit its item.
    let m = [('u', REQ), ('a', STAR)];
    assert_eq!(run(&m, "t"), Err(0));
    // An item left over after every member.
    let m = [('u', REQ), ('t', OPT), ('a', STAR)];
    assert_eq!(run(&m, "utat"), Err(3));
}
