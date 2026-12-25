//! A `.regexp` as a table-driven matcher, for languages without a regular
//! expression engine of their own (C, Lua) and for Rust, whose generated
//! crate then needs no dependency and still builds for `no_std`
//! (dgtlrift/cddlc#351).
//!
//! The table is the deterministic automaton `cddlc validate`'s engine builds
//! for the pattern, so generated code accepts exactly the text the validator
//! does. It runs over the text's UTF-8 bytes:
//!
//! ```text
//! s = START
//! for each byte b: s = trans[s * classes + class[b]]; if s == DEAD: no match
//! match = accept[s]
//! ```

use regex_automata::dfa::{dense, Automaton, StartKind};
use regex_automata::util::start;
use regex_automata::{Anchored, MatchKind};

/// A pattern's matcher: `class` maps each byte to its column, `trans` holds
/// `states` rows of `classes` columns, state [`RegexpDfa::DEAD`] goes nowhere
/// and matching starts in [`RegexpDfa::START`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegexpDfa {
    pub class: [u8; 256],
    pub classes: usize,
    pub states: usize,
    pub trans: Vec<u32>,
    /// Whether text ending in each state matches.
    pub accept: Vec<bool>,
}

/// The most states a table may have: a pattern needing more (large Unicode
/// classes, long counted repetitions) isn't checked by generated code.
const MAX_STATES: usize = 4096;
/// The most table cells.
const MAX_CELLS: usize = 1 << 18;

impl RegexpDfa {
    pub const DEAD: u32 = 0;
    pub const START: u32 = 1;

    /// The matcher for all of a text against `pattern` (RFC 8610 §3.8.3:
    /// the whole text matches), or `None` when the engine can't build one
    /// (word boundaries, say) or it's too large.
    pub fn new(pattern: &str) -> Option<RegexpDfa> {
        let dfa = dense::Builder::new()
            .configure(
                dense::Config::new()
                    .start_kind(StartKind::Anchored)
                    .match_kind(MatchKind::All)
                    .minimize(true)
                    .dfa_size_limit(Some(64 << 20))
                    .determinize_size_limit(Some(64 << 20)),
            )
            .build(&format!(r"(?:{pattern})\z"))
            .ok()?;
        let start = dfa
            .start_state(&start::Config::new().anchored(Anchored::Yes))
            .ok()?;

        // Number the states reachable from the start: the dead state 0, the
        // start 1.
        let mut ids = vec![None, Some(start)];
        let mut index = std::collections::HashMap::new();
        index.insert(start, Self::START);
        let mut rows: Vec<[u32; 256]> = vec![[0; 256]];
        let mut i = 1;
        while i < ids.len() {
            let s = ids[i].expect("a live state");
            let mut row = [0u32; 256];
            for b in 0..=255u8 {
                let t = dfa.next_state(s, b);
                if dfa.is_dead_state(t) || dfa.is_quit_state(t) {
                    continue;
                }
                let n = *index.entry(t).or_insert_with(|| {
                    ids.push(Some(t));
                    (ids.len() - 1) as u32
                });
                row[b as usize] = n;
            }
            rows.push(row);
            if ids.len() > MAX_STATES {
                return None;
            }
            i += 1;
        }
        let accept = ids
            .iter()
            .map(|s| s.is_some_and(|s| dfa.is_match_state(dfa.next_eoi_state(s))))
            .collect();

        // Bytes every state treats alike share a column.
        let mut class = [0u8; 256];
        let mut columns: Vec<Vec<u32>> = Vec::new();
        for b in 0..256 {
            let col: Vec<u32> = rows.iter().map(|r| r[b]).collect();
            let c = match columns.iter().position(|c| *c == col) {
                Some(c) => c,
                None => {
                    columns.push(col);
                    columns.len() - 1
                }
            };
            class[b] = c as u8;
        }
        let classes = columns.len();
        let states = rows.len();
        if classes * states > MAX_CELLS {
            return None;
        }
        let mut trans = vec![0u32; states * classes];
        for (s, row) in rows.iter().enumerate() {
            for b in 0..256 {
                trans[s * classes + class[b] as usize] = row[b];
            }
        }
        Some(RegexpDfa {
            class,
            classes,
            states,
            trans,
            accept,
        })
    }

    /// Whether all of `text` matches: what generated code computes.
    pub fn matches(&self, text: &[u8]) -> bool {
        let mut s = Self::START;
        for &b in text {
            s = self.trans[s as usize * self.classes + self.class[b as usize] as usize];
            if s == Self::DEAD {
                return false;
            }
        }
        self.accept[s as usize]
    }

    /// The smallest unsigned width, in bits, that holds every state number.
    pub fn state_bits(&self) -> u32 {
        match self.states {
            0..=0x100 => 8,
            0x101..=0x1_0000 => 16,
            _ => 32,
        }
    }
}

impl RegexpDfa {
    /// `class`, as a comma-separated list.
    pub fn class_list(&self) -> String {
        self.class
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(",")
    }

    /// `trans`, as a comma-separated list.
    pub fn trans_list(&self) -> String {
        self.trans
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    }

    /// `accept`, as a comma-separated list of `yes` and `no`.
    pub fn accept_list(&self, yes: &str, no: &str) -> String {
        self.accept
            .iter()
            .map(|&a| if a { yes } else { no })
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// A Rust expression: whether all of the text `val_expr` (a `String` or
/// `&str`) matches `pattern`, run on the pattern's [`RegexpDfa`]; `None`
/// when it has none.
pub fn regexp_rust_check(pattern: &str, val_expr: &str) -> Option<String> {
    let d = RegexpDfa::new(pattern)?;
    Some(format!(
        "{{ static C: [u8; 256] = [{class}]; static T: [u16; {nt}] = [{trans}]; \
         static A: [bool; {ns}] = [{accept}]; \
         let mut s = 1usize; let mut ok = true; \
         for &b in ({val_expr}).as_bytes() {{ s = T[s * {k} + C[b as usize] as usize] as usize; \
         if s == 0 {{ ok = false; break; }} }} ok && A[s] }}",
        class = d.class_list(),
        nt = d.trans.len(),
        trans = d.trans_list(),
        ns = d.states,
        accept = d.accept_list("true", "false"),
        k = d.classes,
    ))
}

/// The name a pattern's table has in generated code: `re_` and a hash of the
/// pattern, the same wherever the pattern is checked.
pub fn regexp_name(pattern: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in pattern.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("re_{h:016x}")
}

/// Each `.regexp` without a hook that the module's members, variants and
/// aliases check, once, with its [`regexp_name`] and its table, for a
/// backend that emits the tables apart from the checks. A pattern with no
/// table is left out (and isn't checked).
pub fn module_regexps(m: &crate::IrModule) -> Vec<(String, String, RegexpDfa)> {
    use crate::{Constraint, TypeDef};
    let mut out: Vec<(String, String, RegexpDfa)> = Vec::new();
    let mut add = |cs: &[Constraint]| {
        for c in cs {
            if let Constraint::Regexp {
                pattern,
                hook: None,
            } = c
            {
                if out.iter().all(|(_, p, _)| p != pattern) {
                    if let Some(d) = RegexpDfa::new(pattern) {
                        out.push((regexp_name(pattern), pattern.clone(), d));
                    }
                }
            }
        }
    };
    for t in m.types.values() {
        match t {
            TypeDef::Struct(s) => {
                s.fields.iter().for_each(|f| add(&f.constraints));
                // A text key's (dgtlrift/cddlc#136).
                s.rest
                    .iter()
                    .chain(&s.more_rests)
                    .for_each(|r| add(&r.key_constraints));
            }
            TypeDef::Enum(e) => e.variants.iter().for_each(|v| add(&v.constraints)),
            TypeDef::Alias(a) => add(&a.constraints),
            TypeDef::Array(_) | TypeDef::Map(_) => {}
        }
    }
    out
}
