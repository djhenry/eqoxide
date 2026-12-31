//! The rules of character creation that every view shares.

use crate::charname::check_name;
use crate::config::CharacterCreate;
use crate::session::{CreationOptions, StatAllocation};

/// The number of stats, in the order STR STA AGI DEX WIS INT CHA.
pub const STATS: usize = 7;

/// Returns the sorted values of `pick` that a combination of `options` contains.
fn listed(options: &CreationOptions, pick: impl Fn(&crate::session::CreationCombo) -> Option<u32>) -> Vec<u32> {
    let mut values: Vec<u32> = options.combos.iter().filter_map(pick).collect();
    values.sort_unstable();
    values.dedup();
    values
}

/// Returns the races that the server accepts.
pub fn races(options: &CreationOptions) -> Vec<u32> {
    listed(options, |c| Some(c.race))
}

/// Returns the classes that the server accepts for `race`.
pub fn classes(options: &CreationOptions, race: u32) -> Vec<u32> {
    listed(options, |c| (c.race == race).then_some(c.class))
}

/// Returns the deities that the server accepts for `race` and `class`.
pub fn deities(options: &CreationOptions, race: u32, class: u32) -> Vec<u32> {
    listed(options, |c| (c.race == race && c.class == class).then_some(c.deity))
}

/// Returns the start zones that the server accepts for `race`, `class` and `deity`.
pub fn cities(options: &CreationOptions, race: u32, class: u32, deity: u32) -> Vec<u32> {
    listed(options, |c| (c.race == race && c.class == class && c.deity == deity).then_some(c.zone))
}

/// Returns the stats of `choices`.
pub fn stats(choices: &CharacterCreate) -> [u32; STATS] {
    let c = choices;
    [c.str_, c.sta, c.agi, c.dex, c.wis, c.int_, c.cha]
}

fn set_stats(choices: &mut CharacterCreate, values: [u32; STATS]) {
    let c = choices;
    [c.str_, c.sta, c.agi, c.dex, c.wis, c.int_, c.cha] = values;
}

/// Returns `value` if `list` contains `value`, or the first of `list`.
fn kept(list: &[u32], value: u32) -> u32 {
    if list.contains(&value) { value } else { list.first().copied().unwrap_or(value) }
}

/// A character that a view builds, with a combination that the server accepts.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub name: String,
    pub choices: CharacterCreate,
}

impl Draft {
    /// Constructs a new [`Draft`] of the first combination of `options`, or `None` if `options`
    /// lists no combination.
    pub fn new(options: &CreationOptions) -> Option<Draft> {
        let mut draft = Draft::default();
        draft.choices.race = *races(options).first()?;
        draft.repair(options, None);
        Some(draft)
    }

    pub fn set_race(&mut self, options: &CreationOptions, race: u32) {
        self.change(options, |c| c.race = race);
    }

    pub fn set_class(&mut self, options: &CreationOptions, class: u32) {
        self.change(options, |c| c.class = class);
    }

    pub fn set_deity(&mut self, options: &CreationOptions, deity: u32) {
        self.change(options, |c| c.deity = deity);
    }

    pub fn set_city(&mut self, options: &CreationOptions, zone: u32) {
        self.change(options, |c| c.start_zone = zone);
    }

    pub fn set_gender(&mut self, gender: u32) {
        self.choices.gender = gender.min(1);
    }

    fn change(&mut self, options: &CreationOptions, edit: impl FnOnce(&mut CharacterCreate)) {
        let before = self.allocation(options).map(|a| a.index);
        edit(&mut self.choices);
        self.repair(options, before);
    }

    /// Replaces each choice that the choices above it do not allow. The stats return to the
    /// suggested stats if the allocation is not `before`.
    fn repair(&mut self, options: &CreationOptions, before: Option<u32>) {
        let c = &mut self.choices;
        c.race = kept(&races(options), c.race);
        c.class = kept(&classes(options, c.race), c.class);
        c.deity = kept(&deities(options, c.race, c.class), c.deity);
        c.start_zone = kept(&cities(options, c.race, c.class, c.deity), c.start_zone);
        if before.is_none() || self.allocation(options).map(|a| a.index) != before {
            self.suggest_stats(options);
        }
    }

    /// Returns the stat allocation of the combination, or `None` if `options` lists no such
    /// combination.
    pub fn allocation<'a>(&self, options: &'a CreationOptions) -> Option<&'a StatAllocation> {
        let c = &self.choices;
        let combo = options.combos.iter().find(|k| {
            (k.race, k.class, k.deity, k.zone) == (c.race, c.class, c.deity, c.start_zone)
        })?;
        options.allocations.iter().find(|a| a.index == combo.allocation_index)
    }

    /// Returns the number of stat points that are not spent.
    pub fn points_left(&self, options: &CreationOptions) -> u32 {
        let Some(a) = self.allocation(options) else { return 0 };
        let total: u32 = a.base.iter().chain(&a.default_points).sum();
        total.saturating_sub(stats(&self.choices).iter().sum())
    }

    /// Adds `delta` to the stat at `index`, within the base of the stat and the free points.
    pub fn adjust_stat(&mut self, options: &CreationOptions, index: usize, delta: i32) {
        let Some(a) = self.allocation(options) else { return };
        if index >= STATS {
            return;
        }
        let mut values = stats(&self.choices);
        let highest = values[index] + self.points_left(options);
        values[index] = values[index]
            .saturating_add_signed(delta)
            .clamp(a.base[index], highest.max(a.base[index]));
        set_stats(&mut self.choices, values);
    }

    /// Sets the stats to the allocation that the server suggests.
    pub fn suggest_stats(&mut self, options: &CreationOptions) {
        let Some(a) = self.allocation(options) else { return };
        let values = std::array::from_fn(|i| a.base[i] + a.default_points[i]);
        set_stats(&mut self.choices, values);
    }

    /// Selects a random combination and gender from `seed`, with the suggested stats.
    pub fn randomize(&mut self, options: &CreationOptions, seed: u64) {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut roll = |count: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as usize % count
        };
        if options.combos.is_empty() {
            return;
        }
        let combo = &options.combos[roll(options.combos.len())];
        let c = &mut self.choices;
        (c.race, c.class, c.deity, c.start_zone) = (combo.race, combo.class, combo.deity, combo.zone);
        c.gender = roll(2) as u32;
        self.suggest_stats(options);
    }

    /// Returns why the server cannot accept the draft, or `None` for a complete draft.
    pub fn problem(&self, options: &CreationOptions) -> Option<String> {
        if let Err(violation) = check_name(&self.name) {
            return Some(format!("name: {violation}"));
        }
        match self.points_left(options) {
            0 => None,
            1 => Some("1 stat point is unspent".into()),
            left => Some(format!("{left} stat points are unspent")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{CreationCombo, StatAllocation};

    fn combo(race: u32, class: u32, deity: u32, zone: u32, allocation_index: u32) -> CreationCombo {
        CreationCombo { expansion: 0, race, class, deity, allocation_index, zone }
    }

    fn options() -> CreationOptions {
        let allocation = |index, base, default_points| StatAllocation { index, base, default_points };
        CreationOptions {
            allocations: vec![
                allocation(0, [85, 85, 80, 75, 75, 75, 75], [15, 10, 0, 0, 0, 0, 0]),
                allocation(1, [60, 70, 90, 75, 83, 99, 60], [0, 0, 0, 0, 0, 30, 0]),
            ],
            combos: vec![
                combo(1, 1, 208, 2, 0),
                combo(1, 1, 208, 9, 0),
                combo(6, 11, 206, 42, 1),
                combo(6, 12, 206, 42, 1),
            ],
        }
    }

    #[test]
    fn new_draft_is_complete_apart_from_the_name() {
        let options = options();
        let draft = Draft::new(&options).unwrap();
        assert_eq!((draft.choices.race, draft.choices.class), (1, 1));
        assert_eq!((draft.choices.deity, draft.choices.start_zone), (208, 2));
        assert_eq!(draft.points_left(&options), 0);
        assert!(draft.problem(&options).unwrap().contains("4-15"), "{:?}", draft.problem(&options));
        assert!(Draft::new(&CreationOptions::default()).is_none());
    }

    #[test]
    fn choices_come_from_the_combinations_of_the_server() {
        let options = options();
        assert_eq!(races(&options), [1, 6]);
        assert_eq!(classes(&options, 6), [11, 12]);
        assert_eq!(deities(&options, 1, 1), [208]);
        assert_eq!(cities(&options, 1, 1, 208), [2, 9]);
    }

    #[test]
    fn changing_race_repairs_the_choices_below_it() {
        let options = options();
        let mut draft = Draft::new(&options).unwrap();
        draft.set_race(&options, 6);
        assert_eq!(
            (draft.choices.class, draft.choices.deity, draft.choices.start_zone),
            (11, 206, 42)
        );
        assert_eq!(draft.points_left(&options), 0);
        assert_eq!(stats(&draft.choices), [60, 70, 90, 75, 83, 129, 60]);
    }

    #[test]
    fn a_city_of_the_same_allocation_keeps_the_stats() {
        let options = options();
        let mut draft = Draft::new(&options).unwrap();
        draft.adjust_stat(&options, 0, -5);
        draft.set_city(&options, 9);
        assert_eq!((draft.choices.start_zone, draft.choices.str_), (9, 95));
    }

    #[test]
    fn stats_stay_between_base_and_base_plus_pool() {
        let options = options();
        let mut draft = Draft::new(&options).unwrap();
        draft.adjust_stat(&options, 2, 5);
        assert_eq!(draft.choices.agi, 80, "no point is free to spend");
        draft.adjust_stat(&options, 0, -100);
        assert_eq!((draft.choices.str_, draft.points_left(&options)), (85, 15));
        draft.adjust_stat(&options, 2, 100);
        assert_eq!((draft.choices.agi, draft.points_left(&options)), (95, 0));
        draft.adjust_stat(&options, 7, 1);
    }

    #[test]
    fn problem_reports_name_rule_and_unspent_points() {
        let options = options();
        let mut draft = Draft::new(&options).unwrap();
        draft.name = "Aaab1".into();
        assert!(draft.problem(&options).is_some());
        draft.name = "Aldric".into();
        assert_eq!(draft.problem(&options), None);
        draft.adjust_stat(&options, 0, -3);
        assert_eq!(draft.problem(&options).as_deref(), Some("3 stat points are unspent"));
        draft.suggest_stats(&options);
        assert_eq!(draft.problem(&options), None);
    }

    #[test]
    fn randomize_picks_a_listed_combination() {
        let options = options();
        let mut draft = Draft::new(&options).unwrap();
        let mut picked = std::collections::BTreeSet::new();
        for seed in 0..100 {
            draft.randomize(&options, seed);
            let c = &draft.choices;
            assert!(cities(&options, c.race, c.class, c.deity).contains(&c.start_zone));
            assert!(c.gender <= 1);
            assert_eq!(draft.points_left(&options), 0);
            picked.insert((c.race, c.class, c.start_zone, c.gender));
        }
        assert!(picked.len() > 4, "{picked:?}");
    }
}
