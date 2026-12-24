use std::collections::BTreeSet;

pub trait Named {
    type Name: Ord + ?Sized;

    fn name(&self) -> &Self::Name;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: Vec<String>,
    pub intro: String,
    pub entries: Vec<Entry>,
    pub exists_for_its_entries: bool,
}

impl Named for Entry {
    type Name = str;

    fn name(&self) -> &str {
        &self.name
    }
}

impl Named for Section {
    type Name = [String];

    fn name(&self) -> &[String] {
        &self.name
    }
}

pub fn merged(sides: [&[Section]; 3]) -> Option<Vec<Section>> {
    let mut kept = Vec::new();
    for versions in versions_by_name(sides) {
        let entries = merged_entries(versions.map(|section| match section {
            Some(section) => section.entries.as_slice(),
            None => &[],
        }))?;
        let intros = versions.map(|section| section.map(|section| &section.intro));
        let any = versions.into_iter().flatten().next()?;
        let intro = match changed_by_one_side(intros)? {
            Some(intro) => intro,
            None if entries.is_empty() => continue,
            None if any.exists_for_its_entries => &any.intro,
            None => return None,
        };
        kept.push(Section {
            intro: intro.clone(),
            entries,
            ..any.clone()
        });
    }
    in_order(sides, kept)
}

pub fn merged_entries(sides: [&[Entry]; 3]) -> Option<Vec<Entry>> {
    let mut kept = Vec::new();
    for versions in versions_by_name(sides) {
        kept.extend(changed_by_one_side(versions)?.cloned());
    }
    in_order(sides, kept)
}

pub fn repeats_a_name([merged, base, pr]: [Vec<&str>; 3]) -> bool {
    merged.iter().any(|name| {
        let times = |names: &[&str]| names.iter().filter(|other| *other == name).count();
        times(&merged) > times(&base).max(times(&pr))
    })
}

pub fn changed_by_one_side<T: PartialEq>(
    [base, ancestor, pr]: [Option<T>; 3],
) -> Option<Option<T>> {
    if base == pr || pr == ancestor {
        Some(base)
    } else if base == ancestor {
        Some(pr)
    } else {
        None
    }
}

fn versions_by_name<T: Named>(sides: [&[T]; 3]) -> Vec<[Option<&T>; 3]> {
    let names: BTreeSet<&T::Name> = sides.into_iter().flatten().map(T::name).collect();
    names
        .into_iter()
        .map(|name| sides.map(|side| side.iter().find(|item| item.name() == name)))
        .collect()
}

pub fn in_order<T: Named, K: Named<Name = T::Name>>(
    sides: [&[T]; 3],
    mut kept: Vec<K>,
) -> Option<Vec<K>> {
    let [base, ancestor, pr] = sides.map(|side| side.iter().map(T::name).collect::<Vec<_>>());
    for side in [&base, &ancestor, &pr] {
        if side.iter().collect::<BTreeSet<_>>().len() < side.len() {
            return None;
        }
    }
    let shared = |one: &[&T::Name], other: &[&T::Name]| -> Vec<usize> {
        one.iter()
            .filter_map(|name| other.iter().position(|also| also == name))
            .collect()
    };
    if ![&base, &pr]
        .into_iter()
        .all(|side| shared(side, &ancestor).is_sorted())
    {
        return None;
    }
    let is_kept = |name: &&T::Name| kept.iter().any(|item| item.name() == *name);
    let mut order: Vec<&T::Name> = base.iter().copied().filter(is_kept).collect();
    let mut at = 0;
    for name in pr.iter().copied().filter(is_kept) {
        if let Some(there) = order.iter().position(|placed| *placed == name) {
            at = there + 1;
            continue;
        }
        at += order[at..]
            .iter()
            .take_while(|next| !ancestor.contains(next) && !pr.contains(next))
            .count();
        order.insert(at, name);
        at += 1;
    }
    kept.sort_by_cached_key(|item| order.iter().position(|name| *name == item.name()));
    Some(kept)
}
