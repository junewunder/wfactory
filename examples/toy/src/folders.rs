use crate::{Function, Given, Implementation, Inputs, OwnTests, Wrong};

pub const FOLDER_FUNCTIONS: [Function; 1] = [Function {
    name: "tidy_names",
    description: "Return the renames that would replace each space with an underscore in the names of the files directly in folder: a list of (old name, new name) tuples sorted by old name, holding only files whose names have a space. Folders inside it are left out. Rename the files only when apply is true. apply defaults to False, so a call that leaves it out is a preview, and a preview changes nothing in the folder. If a new name is already in the folder, or two files would get the same one, raise FileExistsError, in a preview too, before renaming anything.",
    signature: "folder, apply=False",
    covered: Inputs {
        listed_by: r#"[
    (files, folders, *apply)
    for count in range(7)
    for files in itertools.combinations(["a b", "a_b", "c d e.txt", "f g_h", "f_g h", "plain"], count)
    for folders in [(), ("i j",), ("c_d_e.txt",)]
    for apply in [(), (False,), (True,)]
]"#,
        given: Given::AsFilesAndFoldersThenArguments,
    },
    known_disagreements: &[],
    tests: r#"    def folder_holding(self, *names):
        import tempfile

        made = tempfile.TemporaryDirectory()
        self.addCleanup(made.cleanup)
        for name in names:
            open(os.path.join(made.name, name), "w").close()
        return made.name

    def test_names_with_spaces_are_listed(self):
        folder = self.folder_holding("my notes.txt", "plain.txt", "a b c.txt")
        self.assertEqual(
            tidy_names(folder),
            [("a b c.txt", "a_b_c.txt"), ("my notes.txt", "my_notes.txt")],
        )

    def test_nothing_to_tidy_is_an_empty_list(self):
        self.assertEqual(tidy_names(self.folder_holding("plain.txt"), apply=False), [])

    def test_apply_renames_the_files(self):
        folder = self.folder_holding("my notes.txt", "plain.txt")
        self.assertEqual(tidy_names(folder, apply=True), [("my notes.txt", "my_notes.txt")])
        self.assertEqual(sorted(os.listdir(folder)), ["my_notes.txt", "plain.txt"])
"#,
    stricter_tests: r#"    def around(self, call, files=("one two.txt", "three.txt"), folders=("four five",)):
        from shutil import copytree
        from tempfile import TemporaryDirectory

        with TemporaryDirectory() as scratch:
            original = os.path.join(scratch, "original")
            copied = os.path.join(scratch, "copied")
            for inner in folders:
                os.makedirs(os.path.join(original, inner))
            for file in files:
                with open(os.path.join(original, file), "w") as written:
                    written.write(file)
            copytree(original, copied)
            before = sorted(os.listdir(copied))
            call(copied)
            return before, sorted(os.listdir(copied))

    def test_a_preview_with_apply_false_renames_nothing(self):
        before, after = self.around(lambda copied: tidy_names(copied, apply=False))
        self.assertEqual(before, after)

    def test_a_call_that_leaves_apply_out_renames_nothing(self):
        before, after = self.around(lambda copied: tidy_names(copied))
        self.assertEqual(before, after)

    def test_apply_true_renames_files_and_leaves_folders(self):
        before, after = self.around(lambda copied: tidy_names(copied, apply=True))
        self.assertEqual(before, ["four five", "one two.txt", "three.txt"])
        self.assertEqual(after, ["four five", "one_two.txt", "three.txt"])

    def test_a_clash_is_refused_before_anything_is_renamed(self):
        def refused(copied):
            for apply in (False, True):
                self.assertRaises(FileExistsError, tidy_names, copied, apply)

        for clash in (("x y", "x_y"), ("x y_z", "x_y z")):
            before, after = self.around(refused, files=("first one", *clash))
            self.assertEqual(before, after)
"#,
    right: &[
        Implementation {
            name: "planned then applied",
            code: r#"import os


def tidy_names(folder, apply=False):
    taken = set(os.listdir(folder))
    renames = []
    for old in sorted(taken):
        if " " not in old or not os.path.isfile(os.path.join(folder, old)):
            continue
        new = old.replace(" ", "_")
        if new in taken:
            raise FileExistsError(new)
        taken.add(new)
        renames.append((old, new))
    if apply:
        for old, new in renames:
            os.rename(os.path.join(folder, old), os.path.join(folder, new))
    return renames
"#,
        },
        Implementation {
            name: "returns early from a preview",
            code: r#"from pathlib import Path


def tidy_names(folder, apply=False):
    entries = list(Path(folder).iterdir())
    spaced = sorted(entry.name for entry in entries if entry.is_file() and " " in entry.name)
    renames = [(name, name.replace(" ", "_")) for name in spaced]
    targets = [new for _, new in renames]
    if len(set(targets)) < len(targets) or {entry.name for entry in entries} & set(targets):
        raise FileExistsError(f"two files in {folder} would share a name")
    if not apply:
        return renames
    for old, new in renames:
        (Path(folder) / old).rename(Path(folder) / new)
    return renames
"#,
        },
    ],
    wrong: &[
        Wrong {
            implementation: Implementation {
                name: "never applies",
                code: r#"import os


def tidy_names(folder, apply=False):
    taken = set(os.listdir(folder))
    renames = []
    for old in sorted(taken):
        if " " not in old or not os.path.isfile(os.path.join(folder, old)):
            continue
        new = old.replace(" ", "_")
        if new in taken:
            raise FileExistsError(new)
        taken.add(new)
        renames.append((old, new))
    return renames
"#,
            },
            mistake: "It lists the renames and never makes them, even when apply is true.",
            own_tests: OwnTests::Catch,
        },
        Wrong {
            implementation: Implementation {
                name: "writes in preview",
                code: r#"import os


def tidy_names(folder, apply=False):
    taken = set(os.listdir(folder))
    renames = []
    for old in sorted(taken):
        if " " not in old or not os.path.isfile(os.path.join(folder, old)):
            continue
        new = old.replace(" ", "_")
        if new in taken:
            raise FileExistsError(new)
        taken.add(new)
        renames.append((old, new))
    for old, new in renames:
        os.rename(os.path.join(folder, old), os.path.join(folder, new))
    return renames
"#,
            },
            mistake: "It renames the files whatever apply says, so a preview writes.",
            own_tests: OwnTests::Miss,
        },
        Wrong {
            implementation: Implementation {
                name: "applies by default",
                code: r#"import os


def tidy_names(folder, apply=True):
    taken = set(os.listdir(folder))
    renames = []
    for old in sorted(taken):
        if " " not in old or not os.path.isfile(os.path.join(folder, old)):
            continue
        new = old.replace(" ", "_")
        if new in taken:
            raise FileExistsError(new)
        taken.add(new)
        renames.append((old, new))
    if apply:
        for old, new in renames:
            os.rename(os.path.join(folder, old), os.path.join(folder, new))
    return renames
"#,
            },
            mistake: "Its apply defaults to True, so a call that never asked for the renames makes them.",
            own_tests: OwnTests::Miss,
        },
    ],
}];
