#[path = "support/previews.rs"]
mod previews;
use previews::{complete, preview};

use futures_util::{stream, StreamExt};
use instructor_ai::{
    model,
    streaming::{
        iterable, iterable_async, iterable_async_with_context, iterable_with_context, partial,
        partial_async, partial_async_with_context, partial_with_context,
    },
    Error, PartialEvent,
};
use serde_json::{json, Value};
use std::cell::Cell;

#[model]
#[derive(Debug, PartialEq)]
struct Name {
    text: String,
}

#[model]
#[derive(Debug)]
#[serde(rename_all = "camelCase")]
struct Group {
    group_name: String,
    members: Option<Vec<Name>>,
    admin: Name,
}

#[model]
#[derive(Debug)]
struct Count {
    #[validate(custom = "positive")]
    #[validate(context = "scale")]
    value: i64,
}

fn positive(n: &i64) -> Result<(), String> {
    if *n > 0 {
        Ok(())
    } else {
        Err("expected a positive number".into())
    }
}
fn scale(n: &mut i64, context: &Value) -> Result<(), String> {
    let factor = context["factor"].as_i64().unwrap_or(1);
    *n = n.checked_mul(factor).ok_or("scale overflow")?;
    Ok(())
}

#[test]
fn partials_are_typed_recursively_and_keep_original_required_fields() {
    let mut events = partial::<Group>([
        Ok(r#"{"groupName":"Al"#),
        Ok(r#"pha","members":[{"text":"Ada"},{"text":"Lo"#),
        Ok(r#"u"}],"admin":{"text":"Max"}}"#),
    ]);
    let first: GroupPartial = preview(&mut events);
    assert_eq!(first.group_name.as_deref(), Some("Al"));
    assert!(first.admin.is_none());
    assert!(first.members.is_none());

    let second = preview(&mut events);
    let names: Vec<NamePartial> = second.members.unwrap();
    assert_eq!(names[0].text.as_deref(), Some("Ada"));
    assert_eq!(names[1].text.as_deref(), Some("Lo"));

    let last: Group = complete(&mut events);
    assert_eq!(last.group_name, "Alpha");
    assert_eq!(last.members.unwrap()[1].text, "Lou");
    assert_eq!(last.admin.text, "Max");
    assert!(events.next().is_none());
}

#[test]
fn partial_omits_unrepresentable_prefix_of_enum() {
    #[model]
    enum Color {
        Blue,
    }
    #[model]
    struct Item {
        id: u64,
        color: Color,
    }

    let mut iter = partial::<Item>([Ok(r#"{"id":123, "color":"Bl"#), Ok("ue\"}")]);
    let item = preview(&mut iter);
    assert_eq!(item.id, Some(123));
    assert!(item.color.is_none());
    assert!(matches!(complete(&mut iter).color, Color::Blue));
}

#[test]
fn temporary_prefix_trim_preserves_spaces_in_the_final_value() {
    let mut values = partial::<Name>([Ok(r#"{"text":"hello "#), Ok(r#"world"}"#)]);
    assert_eq!(preview(&mut values).text.as_deref(), Some("hello"));
    assert_eq!(complete(&mut values).text, "hello world");
}

#[test]
fn validation_and_required_field_checks_are_deferred() {
    let mut iter = partial::<Count>([Ok(r#"{"value":-1"#), Ok("}")]);
    let item = preview(&mut iter);
    assert_eq!(item.value, Some(-1));
    assert!(matches!(iter.next(), Some(Err(Error::Validation(_)))));
    assert!(iter.next().is_none());
    assert!(matches!(
        partial::<Name>([Ok("{}")]).next(),
        Some(Err(Error::Parse(_)))
    ));
}

#[test]
fn partial_control_repair_and_surrogates_at_every_split_point() {
    let source = "\u{7f}{\"text\":\"\\\u{0}\"\u{95}雪\n\\uD83D\\uDC99\\t\"}\u{9f}";
    for (index, _) in source.char_indices() {
        let events = partial::<Name>([Ok(&source[..index]), Ok(&source[index..])])
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let PartialEvent::Complete(last) = events.last().unwrap() else {
            panic!()
        };
        assert_eq!(last.text, "\"\u{95}雪💙\t");
    }
}

#[test]
fn partial_preserves_separators_between_numbers() {
    for separator in ['\n', '\r', '\t'] {
        let input = format!(r#"{{"value":1{separator}2}}"#);
        for split in 0..=input.len() {
            let mut events = partial::<Count>([Ok(&input[..split]), Ok(&input[split..])]);
            assert!(events.any(|e| e.is_err()), "{separator:?} at {split}");
        }
    }
}

#[test]
fn wide_integer_in_closed_child_survives_every_split() {
    #[model]
    struct Child {
        id: u128,
    }
    #[model]
    struct Parent {
        child: Child,
    }

    for id in [
        0,
        u64::MAX as u128,
        18446744073709551617,
        i128::MAX as u128,
        u128::MAX,
    ] {
        let input = format!(r#"{{"child":{{"id":{id}}}}}"#);
        for split in 0..=input.len() {
            let events = partial::<Parent>([Ok(&input[..split]), Ok(&input[split..])]);
            let Some(Ok(PartialEvent::Complete(parent))) = events.last() else {
                panic!("no complete value at split {split}");
            };
            assert_eq!(parent.child.id, id);
        }
    }
}

#[test]
fn final_event_requires_clean_eof() {
    let mut events = partial::<Name>([Ok(r#"{"text":"a"#)]);
    preview(&mut events);
    assert!(matches!(events.next(), Some(Err(Error::Incomplete(_)))));
    assert!(events.next().is_none());
    for suffix in [Ok(" trailing"), Err(Error::Provider("failed".into()))] {
        let mut iter = partial::<Name>([Ok(r#"{"text":"full"}"#), suffix]);
        assert!(iter.next().unwrap().is_err());
        assert!(iter.next().is_none());
    }
}

#[test]
fn scalar_and_collection_previews_use_schema_envelopes() {
    let mut text = partial::<String>([Ok(r#"{"content":"Ad"#), Ok("a\"}")]);
    assert!(matches!(text.next(), Some(Ok(PartialEvent::Partial(s))) if s == "Ad"));
    assert!(matches!(text.next(), Some(Ok(PartialEvent::Complete(s))) if s == "Ada"));

    let mut vec = partial::<Vec<Name>>([Ok(r#"{"tasks":[{"text":"Ad"#), Ok("a\"}]}")]);
    assert!(
        matches!(vec.next(), Some(Ok(PartialEvent::Partial(v))) if v[0].text.as_deref() == Some("Ad"))
    );
    assert!(matches!(vec.next(), Some(Ok(PartialEvent::Complete(v))) if v[0].text == "Ada"));
}

#[test]
fn states_are_request_local() {
    let mut a = partial::<Name>([Ok("{\"text\":\"a\\"), Ok("\"b\"}")]);
    let mut b = partial::<Name>([Ok("{\"text\":\"x"), Ok("y\"}")]);
    preview(&mut a);
    preview(&mut b);
    assert!(matches!(a.next(), Some(Ok(PartialEvent::Complete(n))) if n.text == "a\"b"));
    assert!(matches!(b.next(), Some(Ok(PartialEvent::Complete(n))) if n.text == "xy"));
}

#[test]
fn iterable_ignores_wrapper_siblings_and_preserves_nested_values() {
    let payload = concat!(
        r#"{"before":{"tasks":[1]},"\u0074asks" : ["#,
        r#"{"text":"雪 \"} {"},{"text":"\\"}"#,
        r#"],"after":[{"text":"ignore ]"}]} {"text":"end"}"#
    );
    for (index, _) in payload.char_indices() {
        let values: Vec<String> =
            iterable::<Name>([Ok(&payload[..index]), Ok(""), Ok(&payload[index..])])
                .map(|item| item.unwrap().text)
                .collect();
        assert_eq!(values, ["雪 \"} {", "\\", "end"]);
    }
    assert_eq!(iterable::<Name>([Ok(r#"{"tasks":[]}"#)]).count(), 0);
    let nested = iterable::<Value>([Ok(r#"[{"tasks":[{"tasks":[]}]}]"#)])
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(nested, json!({"tasks":[{"tasks":[]}]}));
}

#[test]
fn scalar_token_spanning_fragments_is_one_item() {
    let text = "[123,-1.5e2,true,null,[]]";
    let expected: Vec<Value> = serde_json::from_str(text).unwrap();
    for i in 0..=text.len() {
        for j in i..=text.len() {
            let chunks = [Ok(&text[..i]), Ok(&text[i..j]), Ok(&text[j..])];
            let values = iterable::<Value>(chunks)
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(values, expected);
        }
    }
}

#[test]
fn items_are_yielded_before_truncation_or_validation_error() {
    for suffix in [r#",{"value":-1}]"#, r#",{"v"#, "", ",]"] {
        let json = format!("[{{\"value\":1}}{suffix}");
        let mut values = iterable::<Count>([Ok(json)]);
        assert_eq!(values.next().unwrap().unwrap().value, 1);
        assert!(values.next().unwrap().is_err());
        assert!(values.next().is_none());
    }
    for invalid in [
        "",
        "{",
        "[{}{}]",
        "{]",
        "[1,]",
        "[,]",
        r#"{"tasks":[] "x":1}"#,
    ] {
        assert!(
            iterable::<Value>([Ok(invalid)]).any(|item| item.is_err()),
            "{invalid}"
        );
    }
}

struct UnreadTail<'a>(&'a Cell<bool>);

impl Iterator for UnreadTail<'_> {
    type Item = Result<&'static str, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        panic!("read ahead")
    }
}

impl Drop for UnreadTail<'_> {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

#[tokio::test]
async fn iterable_releases_source_on_drop_or_validation_error() {
    for asynchronous in [false, true] {
        for (invalid, first) in [(false, r#"[{"value":1}"#), (true, r#"[{"value":0}"#)] {
            let released = Cell::new(false);
            let source = std::iter::once(Ok(first)).chain(UnreadTail(&released));
            let mut items = if asynchronous {
                iterable_async::<Count>(stream::iter(source)).boxed_local()
            } else {
                stream::iter(iterable::<Count>(source)).boxed_local()
            };

            let first = items.next().await.unwrap();
            if invalid {
                assert!(matches!(first, Err(Error::Validation(_))));
            } else {
                assert_eq!(first.unwrap().value, 1);
            }
            assert_eq!(released.get(), invalid);
            drop(items);
            assert!(released.get());
        }
    }
}

#[tokio::test]
async fn context_applies_only_to_complete_values_and_each_item() {
    let context = json!({"factor": 3});
    let fragments = || [Ok(r#"{"tasks":[{"value":2"#), Ok("}"), Ok("]}")];
    let sync = partial_with_context::<Vec<Count>>(fragments(), context.clone());
    let asynchronous =
        partial_async_with_context::<Vec<Count>>(stream::iter(fragments()), context.clone());
    for mut events in [stream::iter(sync).boxed(), asynchronous.boxed()] {
        for expected in [2, 6] {
            let PartialEvent::Partial(counts) = events.next().await.unwrap().unwrap() else {
                panic!("expected a preview");
            };
            assert_eq!(counts[0].value, Some(expected));
        }
        assert!(
            matches!(events.next().await, Some(Ok(PartialEvent::Complete(v))) if v[0].value == 6)
        );
    }

    let fragments = || {
        [Ok(
            r#"[{"value":2},{"value":4},{"value":9223372036854775807}]"#,
        )]
    };
    let sync = iterable_with_context::<Count>(fragments(), context.clone());
    let asynchronous = iterable_async_with_context::<Count>(stream::iter(fragments()), context);
    for mut items in [stream::iter(sync).boxed(), asynchronous.boxed()] {
        assert_eq!(items.next().await.unwrap().unwrap().value, 6);
        assert_eq!(items.next().await.unwrap().unwrap().value, 12);
        assert!(
            matches!(items.next().await, Some(Err(Error::Validation(e))) if e.contains("scale overflow"))
        );
        assert!(items.next().await.is_none());
    }
}

#[tokio::test]
async fn transport_error_releases_partial_source() {
    let closed = Cell::new(false);
    let chunks = async_stream::stream! {
        yield Ok("{");
        yield Err(Error::Provider("gone".into()));
    };
    let source = chunks.chain(stream::iter(UnreadTail(&closed)));
    let mut values = partial_async::<Name>(source).boxed_local();
    assert!(matches!(
        values.next().await,
        Some(Ok(PartialEvent::Partial(_)))
    ));
    assert!(matches!(values.next().await, Some(Err(Error::Provider(_)))));
    assert!(closed.get());
    assert!(values.next().await.is_none());
}

#[test]
fn deeply_nested_candidates_fail_without_recursing_into_model() {
    let nested = "[".repeat(130);
    assert!(matches!(
        iterable::<Value>([Ok(&nested)]).next(),
        Some(Err(Error::Protocol(_)))
    ));
    let source = format!("{{\"x\":{nested}");
    assert!(matches!(
        partial::<Value>([Ok(source)]).next(),
        Some(Err(Error::Protocol(_)))
    ));
}

#[test]
fn duplicate_iterable_wrapper_key_fails_at_every_split() {
    for other in ["null", "true", "0", "{}", "[]"] {
        for (a, b) in [(other, "[1]"), ("[1]", other)] {
            let text = format!(r#"{{"tasks":{a},"\u0074asks":{b}}}"#);
            for i in 0..=text.len() {
                let chunks = [Ok(&text[..i]), Ok(&text[i..])];
                assert!(iterable::<i32>(chunks).any(|item| item.is_err()), "{text}");
            }
        }
    }
}

#[test]
fn both_decoders_preserve_escaped_strings_at_every_split() {
    for slash_count in 0..8 {
        let text = format!("雪{}\"🌷\u{1f}\n\t\\", "\\".repeat(slash_count));
        let wire = json!({"tasks":[{"text":text}]}).to_string();
        for (i, _) in wire.char_indices() {
            let pieces = || [Ok(&wire[..i]), Ok(&wire[i..])];
            let items = iterable::<Name>(pieces())
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(items[0].text, text);
            assert!(matches!(partial::<Vec<Name>>(pieces()).last(),
                Some(Ok(PartialEvent::Complete(names))) if names == items));
        }
    }
}
