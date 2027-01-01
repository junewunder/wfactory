#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;

use cache::{Cache, Each, Error, Key, PAGES_BEFORE_A_MERGE, WRITTEN_BY_ANOTHER};
use kept_results::Turn;
use kept_results::wire::{Answers, Asks, Shared, VERSION, hear, say};
use store::Store;
use uuid::Uuid;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        drop(Store::open(&dir.path().join(cache::STATE_DATABASE), Uuid::from_u128(1)).unwrap());
        World { dir }
    }

    fn cache(&self) -> Cache {
        Cache::open(self.dir.path()).unwrap()
    }

    fn pages(&self) -> Vec<PathBuf> {
        let entries = self.dir.path().join("builds").join("entries");
        std::fs::read_dir(entries)
            .map(|found| {
                found
                    .map(|entry| entry.unwrap().path().join("files").join("page"))
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn spoil(page: &Path) {
    rewrite(page, |_| "cut sho".to_owned());
}

fn rewrite(page: &Path, how: impl FnOnce(String) -> String) {
    let text = std::fs::read_to_string(page).unwrap();
    std::fs::remove_file(page).unwrap();
    std::fs::write(page, how(text)).unwrap();
}

fn shared(cache: &Cache, version: &str) -> Key {
    cache
        .key("lengths")
        .unwrap()
        .value("counter", version)
        .build()
        .unwrap()
}

fn lengths(items: Vec<String>) -> Result<Vec<usize>, Error> {
    Ok(items.iter().map(String::len).collect())
}

fn asked(cache: &mut Cache, version: &str, items: &[String]) -> Each<usize> {
    let key = shared(cache, version);
    cache.get_or_build_each(&key, items, lengths).unwrap()
}

fn texts(of: std::ops::Range<usize>) -> Vec<String> {
    of.map(|number| "x".repeat(number)).collect()
}

#[test]
fn a_change_to_one_of_many_makes_one_again_and_a_change_to_what_they_share_makes_all() {
    let world = World::new();
    let mut items = texts(0..500);
    assert_eq!(asked(&mut world.cache(), "1", &items).made, 500);
    let again = asked(&mut world.cache(), "1", &items);
    assert_eq!((again.made, again.not_kept), (0, None));
    items[250] = "changed".to_owned();
    let changed = asked(&mut world.cache(), "1", &items);
    assert_eq!((changed.made, changed.results[250]), (1, 7));
    assert_eq!(changed.results[499], 499);
    assert_eq!(asked(&mut world.cache(), "2", &items).made, 500);
    assert_eq!(asked(&mut world.cache(), "1", &items).made, 0);
}

#[test]
fn pages_are_merged_when_they_pile_up_and_nothing_wanted_is_lost() {
    let world = World::new();
    let mut cache = world.cache();
    let every = usize::try_from(PAGES_BEFORE_A_MERGE).unwrap() * 2 + 3;
    for number in 0..every {
        assert_eq!(asked(&mut cache, "1", &texts(number..number + 1)).made, 1);
    }
    let merged = world
        .pages()
        .iter()
        .map(|page| std::fs::read_to_string(page).unwrap().lines().count())
        .max();
    assert_eq!(merged, Some(every - 3));
    assert_eq!(asked(&mut cache, "1", &texts(0..every)).made, 0);
}

#[test]
fn a_merged_page_alone_answers_for_the_pages_before_it() {
    let world = World::new();
    let mut cache = world.cache();
    let every = usize::try_from(PAGES_BEFORE_A_MERGE).unwrap();
    for number in 0..every {
        let _ = asked(&mut cache, "1", &texts(number..number + 1));
    }
    for page in world.pages() {
        if std::fs::read_to_string(&page).unwrap().lines().count() == 1 {
            spoil(&page);
        }
    }
    assert_eq!(asked(&mut cache, "1", &texts(0..every)).made, 0);
}

#[test]
fn a_page_that_does_not_read_is_as_good_as_none() {
    let world = World::new();
    let mut cache = world.cache();
    let items = texts(0..10);
    let _ = asked(&mut cache, "1", &items);
    for page in world.pages() {
        spoil(&page);
    }
    assert_eq!(asked(&mut cache, "1", &items).made, 10);
    assert_eq!(asked(&mut cache, "1", &items).made, 0);
}

fn holds_while(state: &Path, items: usize, then: impl FnOnce(&dyn Fn()) + Send) {
    let (is_making, wait_for_making) = channel();
    let (may_end, wait_for_end) = channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut cache = Cache::open(state).unwrap();
            let key = shared(&cache, "1");
            cache
                .get_or_build_each(&key, &texts(0..items), |items| {
                    let _ = is_making.send(());
                    let _ = wait_for_end.recv();
                    lengths(items)
                })
                .unwrap()
        });
        wait_for_making.recv().unwrap();
        then(&|| may_end.send(()).unwrap());
        drop(may_end);
    });
}

#[test]
fn a_few_do_not_wait_for_another_process_that_is_making_many() {
    let world = World::new();
    holds_while(world.dir.path(), 40, |_| {
        let few = asked(&mut world.cache(), "1", &texts(0..3));
        assert_eq!((few.results, few.made), (vec![0, 1, 2], 3));
        assert_eq!(few.not_kept.as_deref(), Some(WRITTEN_BY_ANOTHER));
    });
}

#[test]
fn many_wait_and_take_what_the_other_made() {
    let world = World::new();
    holds_while(world.dir.path(), 32, |end| {
        std::thread::scope(|scope| {
            let many = scope.spawn(|| asked(&mut world.cache(), "1", &texts(0..40)));
            std::thread::sleep(std::time::Duration::from_millis(200));
            end();
            let many = many.join().unwrap();
            assert_eq!((many.made, many.not_kept), (8, None));
        });
    });
}

#[test]
fn a_failure_keeps_the_batches_before_it_and_frees_the_page() {
    let world = World::new();
    let mut cache = world.cache();
    let key = shared(&cache, "1");
    let mut batches = 0;
    let failed = cache.get_or_build_each(&key, &texts(0..100), |items| {
        batches += 1;
        if batches == 2 {
            return Err(Error::UnnamedKey);
        }
        lengths(items)
    });
    assert!(failed.is_err());
    let rest = asked(&mut cache, "1", &texts(0..100));
    assert_eq!((rest.made, rest.not_kept), (68, None));
}

#[test]
fn a_shared_file_that_changes_meanwhile_is_told_and_nothing_is_kept() {
    let world = World::new();
    let mut cache = world.cache();
    let rules = world.dir.path().join("rules");
    std::fs::write(&rules, "one").unwrap();
    let key = cache.key("ruled").unwrap().file(&rules).build().unwrap();
    let changed = cache.get_or_build_each(&key, &texts(0..3), |items| {
        std::fs::write(&rules, "two").unwrap();
        lengths(items)
    });
    assert!(
        matches!(changed, Err(Error::InputChanged { .. })),
        "{changed:?}"
    );
    assert!(world.pages().is_empty());
}

fn exchange(world: &World, asks: &[Asks]) -> Vec<Answers> {
    let mut said = Vec::new();
    for ask in asks {
        say(&mut said, ask).unwrap();
    }
    let mut heard = Vec::new();
    cache::serve(&mut world.cache(), &mut said.as_slice(), &mut heard).unwrap();
    let mut heard = heard.as_slice();
    std::iter::from_fn(|| hear(&mut heard).unwrap()).collect()
}

fn open(version: u32) -> Asks {
    Asks::Open {
        version,
        name: "lengths".to_owned(),
        shared: vec![Shared::Value {
            name: "counter".to_owned(),
            bytes: b"1".to_vec(),
        }],
    }
}

#[test]
fn another_process_is_answered_from_the_same_pages() {
    let world = World::new();
    let made = BTreeMap::from([("a".to_owned(), "1".to_owned())]);
    let wanted = vec!["a".to_owned(), "b".to_owned()];
    let first = exchange(
        &world,
        &[
            open(VERSION),
            Asks::Claim { wait: true },
            Asks::Keep { made: made.clone() },
        ],
    );
    assert_eq!(
        first,
        [Answers::Opened, Answers::Turn(Turn::Yours), Answers::Kept]
    );
    let second = exchange(&world, &[open(VERSION), Asks::Read { wanted }]);
    assert_eq!(second, [Answers::Opened, Answers::Found(made)]);
}

#[test]
fn a_process_that_ends_with_a_page_claimed_leaves_it_to_the_next() {
    let world = World::new();
    let claims = [open(VERSION), Asks::Claim { wait: false }];
    for _ in 0..2 {
        assert_eq!(
            exchange(&world, &claims),
            [Answers::Opened, Answers::Turn(Turn::Yours)]
        );
    }
    assert_eq!(asked(&mut world.cache(), "1", &texts(0..3)).not_kept, None);
}

#[test]
fn a_process_built_with_another_wf_is_told_to_pin_the_same_one() {
    let answers = exchange(&World::new(), &[open(VERSION + 1)]);
    assert!(
        matches!(answers.as_slice(), [Answers::Trouble(why)] if why.contains("pin kept-results and wf to the same commit")),
        "{answers:?}"
    );
}

#[test]
fn a_page_cut_in_the_middle_of_a_number_gives_no_part_of_it() {
    let world = World::new();
    let mut cache = world.cache();
    let long = ["x".repeat(12345)];
    let _ = asked(&mut cache, "1", &long);
    for page in world.pages() {
        rewrite(&page, |text| text[..text.len() - 3].to_owned());
    }
    let again = asked(&mut cache, "1", &long);
    assert_eq!((again.results, again.made), (vec![12345], 1));
}

#[test]
fn a_page_whose_file_is_gone_is_as_good_as_none() {
    let world = World::new();
    let mut cache = world.cache();
    let _ = asked(&mut cache, "1", &texts(0..3));
    for page in world.pages() {
        std::fs::remove_file(page).unwrap();
    }
    assert_eq!(asked(&mut cache, "1", &texts(0..3)).made, 3);
    assert_eq!(asked(&mut cache, "1", &texts(0..3)).made, 0);
}

#[test]
fn a_shared_file_that_changes_is_told_also_where_nothing_would_be_kept() {
    let world = World::new();
    let rules = world.dir.path().join("rules");
    std::fs::write(&rules, "one").unwrap();
    let ruled = |cache: &Cache| {
        cache
            .key("lengths")
            .unwrap()
            .value("counter", "1")
            .file(&rules)
            .build()
            .unwrap()
    };
    let (is_making, wait_for_making) = channel();
    let (may_end, wait_for_end) = channel::<()>();
    std::thread::scope(|scope| {
        let (world, ruled) = (&world, &ruled);
        scope.spawn(move || {
            let mut cache = world.cache();
            let key = ruled(&cache);
            let _ = cache.get_or_build_each(&key, &texts(0..1), |items| {
                is_making.send(()).unwrap();
                let _ = wait_for_end.recv();
                lengths(items)
            });
        });
        wait_for_making.recv().unwrap();
        let mut cache = world.cache();
        let key = ruled(&cache);
        std::fs::write(&rules, "two").unwrap();
        let few = cache.get_or_build_each(&key, &texts(2..3), lengths);
        assert!(matches!(few, Err(Error::InputChanged { .. })), "{few:?}");
        drop(may_end);
    });
}

#[expect(
    clippy::disallowed_methods,
    reason = "a page's times are compared with the clock the cache reads"
)]
fn aged(text: &str, days: i64) -> String {
    let at =
        (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(days * 24)).as_millisecond();
    text.lines()
        .map(|line| {
            let parts: Vec<&str> = line.splitn(3, ' ').collect();
            format!("{} {at} {}\n", parts[0], parts[2])
        })
        .collect()
}

#[test]
fn a_merge_leaves_what_was_wanted_lately_and_drops_what_was_not() {
    let world = World::new();
    let mut cache = world.cache();
    let _ = asked(&mut cache, "1", &texts(0..20));
    for page in world.pages() {
        rewrite(&page, |text| aged(&text, 15));
    }
    assert_eq!(asked(&mut cache, "1", &texts(0..10)).made, 0);
    let every = usize::try_from(PAGES_BEFORE_A_MERGE).unwrap();
    for number in 100..100 + every {
        let _ = asked(&mut cache, "1", &texts(number..number + 1));
    }
    assert_eq!(asked(&mut cache, "1", &texts(0..10)).made, 0);
    assert_eq!(asked(&mut cache, "1", &texts(10..20)).made, 10);
}

#[test]
fn why_compares_what_pages_share_and_not_one_page_with_the_one_before() {
    let world = World::new();
    let mut cache = world.cache();
    let store = || {
        Store::open(
            &world.dir.path().join(cache::STATE_DATABASE),
            Uuid::from_u128(1),
        )
        .unwrap()
    };
    let _ = asked(&mut cache, "1", &texts(0..100));
    let alone = cache::why(store().sql().unwrap(), "lengths")
        .unwrap()
        .unwrap();
    assert!(alone.newest.page().is_some_and(|page| page != "0"));
    assert_eq!(alone.last_entry, None);
    let _ = asked(&mut cache, "2", &texts(0..100));
    let why = cache::why(store().sql().unwrap(), "lengths")
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            why.changed.as_slice(),
            [cache::Changed::Differs { was, now }]
                if was.shown.as_deref() == Some("1") && now.shown.as_deref() == Some("2")
        ),
        "{:?}",
        why.changed
    );
}

#[test]
fn another_process_gets_what_was_made_of_the_file_it_named_and_keeps_nothing_of_a_changed_one() {
    let world = World::new();
    let rules = world.dir.path().join("rules");
    std::fs::write(&rules, "one").unwrap();
    let named = || Asks::Open {
        version: VERSION,
        name: "ruled".to_owned(),
        shared: vec![Shared::File {
            path: rules.clone(),
            digest: cache::content_of(&rules).unwrap(),
        }],
    };
    let of_one = named();
    std::fs::write(&rules, "two").unwrap();
    let made = BTreeMap::from([("a".to_owned(), "1".to_owned())]);
    let late = exchange(
        &world,
        &[of_one, Asks::Claim { wait: true }, Asks::Keep { made }],
    );
    assert!(
        matches!(late.last(), Some(Answers::Trouble(why)) if why.contains("changed")),
        "{late:?}"
    );
    let wanted = vec!["a".to_owned()];
    let next = exchange(&world, &[named(), Asks::Read { wanted }]);
    assert_eq!(next[1], Answers::Found(BTreeMap::new()));
}

#[test]
fn an_old_result_that_no_longer_reads_gives_way_to_the_one_made_now() {
    let world = World::new();
    let mut cache = world.cache();
    let _ = asked(&mut cache, "1", &texts(3..4));
    for page in world.pages() {
        rewrite(&page, |text| aged(&text, 8).replace(" 3\n", " \"three\"\n"));
    }
    assert_eq!(asked(&mut cache, "1", &texts(3..4)).made, 1);
    assert_eq!(asked(&mut cache, "1", &texts(3..4)).made, 0);
}

#[test]
fn why_takes_one_file_at_two_paths_for_no_change() {
    let world = World::new();
    let mut cache = world.cache();
    for tree in ["a", "b"] {
        let rules = world.dir.path().join(tree);
        std::fs::write(&rules, "same").unwrap();
        let key = cache.key("ruled").unwrap().file(&rules).build().unwrap();
        let items = [tree.to_owned()];
        let _ = cache.get_or_build_each(&key, &items, lengths).unwrap();
    }
    let store = Store::open(
        &world.dir.path().join(cache::STATE_DATABASE),
        Uuid::from_u128(1),
    )
    .unwrap();
    let why = cache::why(store.sql().unwrap(), "ruled").unwrap().unwrap();
    assert_eq!((why.last_entry, why.changed), (None, Vec::new()));
}
