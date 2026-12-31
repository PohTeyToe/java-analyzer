//! Pull Up / Push Down 的测试。

use test_fixture::fixture;

fn apply(fx: &test_fixture::Fixture, change: &crate::SourceChange) -> Vec<(String, String)> {
    let mut files = Vec::new();
    for (file_id, edits) in &change.edits {
        let file = fx
            .files
            .iter()
            .find(|file| file.file_id == *file_id)
            .expect("edit outside the fixture");
        let mut text = file.source.text(&fx.db).to_string();
        for edit in edits.iter().rev() {
            text.replace_range(
                usize::from(edit.range.start())..usize::from(edit.range.end()),
                &edit.new_text,
            );
        }
        files.push((file.path.clone(), text));
    }
    files.sort();
    files
}

fn text<'a>(files: &'a [(String, String)], path: &str) -> &'a str {
    files
        .iter()
        .find(|(name, _)| name == path)
        .map(|(_, text)| text.as_str())
        .expect("expected file")
}

#[test]
fn pull_up_moves_a_method_and_the_members_it_uses() {
    let fx = fixture(
        r#"
class Animal {
}
class Dog extends Animal {
    int tail;
    int wag() { return tail; }
}
class Main {
    int run(Dog dog) { return dog.wag(); }
}
"#,
    );
    let at = position_with(&fx, "Dog");
    let info =
        crate::hierarchy_refactor::pull_up_info(&fx.db, crate::WindowScope::All, at).unwrap();
    assert_eq!(info.class_name, "Dog");
    assert_eq!(info.targets[0].id, "Animal");
    assert!(info.members.iter().any(|m| m.id == "field:tail"));
    assert!(info.members.iter().any(|m| m.id == "method:wag()"));

    let choice = |id: &str| crate::HierarchyChoice {
        id: id.to_owned(),
        make_abstract: false,
    };
    let change = crate::hierarchy_refactor::pull_up_edit(
        &fx.db,
        crate::WindowScope::All,
        at,
        "Animal",
        &[choice("method:wag()")],
    )
    .unwrap();
    let files = apply(&fx, &change);
    let animal = text(&files, "/Main.java");
    assert!(animal.contains("int tail;"), "{animal}");
    assert!(animal.contains("int wag() { return tail; }"), "{animal}");
    let dog = animal
        .split("class Dog")
        .nth(1)
        .unwrap_or("")
        .split("class Main")
        .next()
        .unwrap_or("");
    assert!(!dog.contains("int tail;"), "{animal}");
    assert!(!dog.contains("wag()"), "{animal}");
}

fn position_with(fx: &test_fixture::Fixture, class: &str) -> crate::FilePosition {
    let file = fx.files.first().unwrap();
    let text = file.source.text(&fx.db).to_string();
    let offset = text.find(class).unwrap() as u32 + 1;
    crate::FilePosition {
        file_id: file.file_id,
        offset: syntax::TextSize::from(offset),
    }
}

#[test]
fn push_down_moves_a_method_into_every_direct_subclass() {
    let fx = fixture(
        r#"
class Animal {
    String name;
    String describe() { return name; }
}
class Dog extends Animal {}
class Cat extends Animal {}
"#,
    );
    let at = position_with(&fx, "Animal");
    let info =
        crate::hierarchy_refactor::push_down_info(&fx.db, crate::WindowScope::All, at).unwrap();
    assert_eq!(info.class_name, "Animal");
    assert_eq!(info.targets.len(), 2);
    let choice = crate::HierarchyChoice {
        id: "method:describe()".to_owned(),
        make_abstract: false,
    };
    let (change, warnings) =
        crate::hierarchy_refactor::push_down_edit(&fx.db, crate::WindowScope::All, at, &[choice])
            .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let files = apply(&fx, &change);
    let all = text(&files, "/Main.java");
    let base = all.split("class Dog").next().unwrap_or("");
    assert!(!base.contains("describe()"), "{all}");
    assert_eq!(
        all.matches("String describe() { return name; }").count(),
        2,
        "{all}"
    );
}

#[test]
fn push_down_warns_about_uses_that_no_longer_compile() {
    let fx = fixture(
        r#"
class Animal {
    int legs;
    String describe() { return "legs: " + legs; }
    String summary() { return describe(); }
}
class Dog extends Animal {
    String own() { return describe() + this.describe() + super.describe(); }
}
class Puppy extends Dog {
    String again() { return describe(); }
}
class Cat extends Animal {}
class Zoo {
    String show(Animal a, Dog d) { return a.describe() + d.describe(); }
}
"#,
    );
    let at = position_with(&fx, "Animal");
    let choices = [
        crate::HierarchyChoice {
            id: "method:describe()".to_owned(),
            make_abstract: false,
        },
        crate::HierarchyChoice {
            id: "field:legs".to_owned(),
            make_abstract: false,
        },
    ];
    let (_, warnings) =
        crate::hierarchy_refactor::push_down_edit(&fx.db, crate::WindowScope::All, at, &choices)
            .unwrap();
    let text = fx.files[0].source.text(&fx.db).to_string();
    let line_of = |w: &crate::HierarchyWarning| {
        let start = usize::from(w.location.range.start());
        text[..start].lines().last().unwrap_or("").trim().to_owned()
    };
    // `summary()` left in the base and `a.describe()` (static type Animal) break. The calls inside
    // Dog and Puppy, through a `Dog` variable, and `legs` inside the moved method keep compiling.
    let mut lines: Vec<String> = warnings.iter().map(line_of).collect();
    lines.sort();
    assert_eq!(
        lines,
        [
            "String show(Animal a, Dog d) { return a.",
            "String summary() { return"
        ],
        "{warnings:?}"
    );
}

#[test]
fn push_down_warns_once_per_private_access_in_copied_code() {
    let fx = fixture(
        "class Base {
            private int count;
            private int step() { return 1; }
            int sum() { return this.count + step(); }
            int next = count;
        }
        class Left extends Base {}
        class Right extends Base {}",
    );
    let at = position_with(&fx, "Base");
    let choice = |id: &str| crate::HierarchyChoice {
        id: id.into(),
        make_abstract: false,
    };
    let check = |choices: &[crate::HierarchyChoice]| {
        let (_, warnings) =
            crate::hierarchy_refactor::push_down_edit(&fx.db, crate::WindowScope::All, at, choices)
                .unwrap();
        let text = fx.files[0].source.text(&fx.db);
        warnings
            .iter()
            .map(|w| {
                assert_eq!(w.location.file_id, at.file_id);
                let range = w.location.range;
                text[usize::from(range.start())..usize::from(range.end())].to_owned()
            })
            .collect::<Vec<_>>()
    };
    let mut choices = vec![choice("method:sum()"), choice("field:next")];
    assert_eq!(check(&choices), ["count", "step", "count"]);
    choices[0].make_abstract = true;
    assert_eq!(check(&choices), ["count", "step", "count"]);
    choices.extend([choice("field:count"), choice("method:step()")]);
    assert!(check(&choices).is_empty());
}

#[test]
fn push_down_warns_about_types_members_of_types_and_other_packages() {
    let fx = fixture(
        r#"//- /p/Base.java
package p;
public class Base {
    private static class Node { Node next; }
    static class Open { private int hidden; public int shown; }
    protected static class Shared { protected int count; }
    protected int inherited;
    int local;
    void walk() {
        class Own { private int mine; }
        Node node = null;
        Open open = null;
        int sum = open.hidden + open.shown + inherited + local + new Own().mine;
        clone();
        Shared shared = null;
        new Shared() { int twice() { return count + super.count; } };
    }
}
class Near extends Base {}
//- /q/Far.java
package q;
class Far extends p.Base {}
"#,
    );
    let warned = |files: usize| {
        use base_db::{ScopeContents, WindowFiles, WindowProject};
        use std::sync::Arc;
        let scope = ScopeContents::builder(
            Arc::new(WindowProject::default()),
            Arc::new(WindowFiles {
                open: fx.files[..files].iter().map(|file| file.file_id).collect(),
                ..WindowFiles::default()
            }),
        )
        .new(&fx.db);
        let choice = crate::HierarchyChoice {
            id: "method:walk()".into(),
            make_abstract: false,
        };
        let (_, warnings) = crate::hierarchy_refactor::push_down_edit(
            &fx.db,
            crate::WindowScope::Window(scope),
            position_with(&fx, "Base"),
            &[choice],
        )
        .unwrap();
        let text = fx.files[0].source.text(&fx.db);
        let ranges = warnings.iter().map(|w| w.location.range);
        let names = ranges.map(|r| text[usize::from(r.start())..usize::from(r.end())].to_owned());
        names.collect::<Vec<_>>()
    };
    assert_eq!(warned(1), ["Node", "hidden"]);
    assert_eq!(warned(2), ["Node", "Open", "hidden", "local"]);
}

#[test]
fn push_down_skips_replaced_bodies_and_unrelated_names() {
    let fx = fixture(
        "class Base {
            private int count;
            int sum() { return count; }
            int other() { int count = 1; return count; }
        }
        class Left extends Base { int sum() { return 2; } }",
    );
    let choices = ["method:sum()", "method:other()"].map(|id| crate::HierarchyChoice {
        id: id.into(),
        make_abstract: false,
    });
    let (_, warnings) = crate::hierarchy_refactor::push_down_edit(
        &fx.db,
        crate::WindowScope::All,
        position_with(&fx, "Base"),
        &choices,
    )
    .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn push_down_can_keep_an_abstract_declaration_in_the_base() {
    let fx = fixture(
        r#"
class Animal {
    String name;
    String describe() { return name; }
}
class Dog extends Animal {}
class Cat extends Animal {}
"#,
    );
    let at = position_with(&fx, "Animal");
    let choice = crate::HierarchyChoice {
        id: "method:describe()".to_owned(),
        make_abstract: true,
    };
    let (change, warnings) =
        crate::hierarchy_refactor::push_down_edit(&fx.db, crate::WindowScope::All, at, &[choice])
            .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let files = apply(&fx, &change);
    let all = text(&files, "/Main.java");
    assert!(all.contains("abstract class Animal"), "{all}");
    assert!(all.contains("abstract String describe();"), "{all}");
    assert_eq!(all.matches("@Override").count(), 2, "{all}");
}

#[test]
fn pull_up_to_an_interface_declares_it_there_and_keeps_the_body() {
    let fx = fixture(
        r#"
interface Speaker {
}
class Dog implements Speaker {
    String bark() { return "woof"; }
}
"#,
    );
    let at = position_with(&fx, "Dog");
    let choice = crate::HierarchyChoice {
        id: "method:bark()".to_owned(),
        make_abstract: false,
    };
    let change = crate::hierarchy_refactor::pull_up_edit(
        &fx.db,
        crate::WindowScope::All,
        at,
        "Speaker",
        &[choice],
    )
    .unwrap();
    let files = apply(&fx, &change);
    let all = text(&files, "/Main.java");
    assert!(all.contains("String bark();"), "{all}");
    assert!(all.contains("@Override"), "{all}");
    assert_eq!(
        all.matches("String bark() { return \"woof\"; }").count(),
        1,
        "{all}"
    );
}

#[test]
fn pull_up_abstract_to_a_class_makes_the_target_abstract() {
    let fx = fixture(
        r#"
class Animal {
}
class Dog extends Animal {
    String bark() { return "woof"; }
}
"#,
    );
    let at = position_with(&fx, "Dog");
    let choice = crate::HierarchyChoice {
        id: "method:bark()".to_owned(),
        make_abstract: true,
    };
    let change = crate::hierarchy_refactor::pull_up_edit(
        &fx.db,
        crate::WindowScope::All,
        at,
        "Animal",
        &[choice],
    )
    .unwrap();
    let files = apply(&fx, &change);
    let all = text(&files, "/Main.java");
    assert!(all.contains("abstract class Animal"), "{all}");
    assert!(all.contains("abstract String bark();"), "{all}");
    assert!(all.contains("@Override"), "{all}");
}

#[test]
fn pull_up_refuses_a_member_from_an_intermediate_class() {
    let fx = fixture(
        r#"
class Root {
}
class Middle extends Root {
    int middle;
}
class Dog extends Middle {
    int wag() { return middle; }
}
"#,
    );
    let at = position_with(&fx, "Dog");
    let choice = crate::HierarchyChoice {
        id: "method:wag()".to_owned(),
        make_abstract: false,
    };
    let error = crate::hierarchy_refactor::pull_up_edit(
        &fx.db,
        crate::WindowScope::All,
        at,
        "Root",
        &[choice],
    )
    .unwrap_err();
    assert!(
        error.iter().any(|message| message.contains("`middle`")),
        "{error:?}"
    );
}

#[test]
fn pull_up_rejects_incompatible_sibling_overrides() {
    for (method, sibling) in [
        ("public Word token()", "public Token token()"),
        ("public Word token()", "protected Word token()"),
        ("public Word token()", "public static Word token()"),
        ("public final Word token()", "public Word token()"),
        ("int token()", "long token()"),
    ] {
        let fx = fixture(&format!(
            "class Token {{}} class Word extends Token {{}}
             class Base {{}}
             class Left extends Base {{ {method} {{ throw null; }} }}
             class Right extends Base {{}}
             class Leaf extends Right {{ {sibling} {{ throw null; }} }}"
        ));
        let choice = crate::HierarchyChoice {
            id: "method:token()".into(),
            make_abstract: false,
        };
        let result = crate::hierarchy_refactor::pull_up_edit(
            &fx.db,
            crate::WindowScope::All,
            position_with(&fx, "Left"),
            "Base",
            &[choice],
        );
        let problems = result.unwrap_err();
        assert!(
            problems
                .iter()
                .any(|m| m.contains("Leaf") && m.contains("token")),
            "{problems:?}"
        );
    }
}

#[test]
fn pull_up_checks_dependencies_and_allows_covariant_returns_and_overloads() {
    for (sibling, allowed) in [
        ("Object token(int n)", false),
        ("Word token(int n)", true),
        ("Object token(long n)", true),
    ] {
        let fx = fixture(&format!(
            "class Object {{}} class Token extends Object {{}} class Word extends Token {{}}
             class Base {{}}
             class Left extends Base {{
                 Token read() {{ return token(1); }}
                 Token token(int n) {{ return null; }}
             }}
             class Right extends Base {{ {sibling} {{ return null; }} }}"
        ));
        let choice = crate::HierarchyChoice {
            id: "method:read()".into(),
            make_abstract: false,
        };
        let result = crate::hierarchy_refactor::pull_up_edit(
            &fx.db,
            crate::WindowScope::All,
            position_with(&fx, "Left"),
            "Base",
            &[choice],
        );
        assert_eq!(result.is_ok(), allowed, "{sibling}: {result:?}");
    }
}

#[test]
fn pull_up_ignores_other_windows_and_non_inherited_methods() {
    use base_db::{ScopeContents, WindowFiles, WindowProject};
    use std::sync::Arc;
    let fx = fixture(
        r#"//- /p/Base.java
package p;
public class Base {}
class Left extends Base { int read() { return 1; } }
//- /q/Other.java
package q;
class Other extends p.Base { long read() { return 2; } }
//- /p/Right.java
package p;
class Right extends Base { long read() { return 3; } }
"#,
    );
    let scope = ScopeContents::builder(
        Arc::new(WindowProject::default()),
        Arc::new(WindowFiles {
            open: fx.files[..2].iter().map(|file| file.file_id).collect(),
            ..WindowFiles::default()
        }),
    )
    .new(&fx.db);
    let pull = |window| {
        let choice = crate::HierarchyChoice {
            id: "method:read()".into(),
            make_abstract: false,
        };
        crate::hierarchy_refactor::pull_up_edit(
            &fx.db,
            window,
            position_with(&fx, "Left"),
            "p.Base",
            &[choice],
        )
    };
    assert!(pull(crate::WindowScope::Window(scope)).is_ok());
    assert!(pull(crate::WindowScope::All).is_err());
}
