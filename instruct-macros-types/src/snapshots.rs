//! Runtime operations used by model derives on parsed JSON snapshots.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;

use std::any::Any;

use crate::{InstructMacro, PartialModel};

// Validation and partial conversion are separately derived. Carry the slot
// in the provisional typed snapshot through the validation walk without
// imposing validation bounds on PartialModel or partial bounds on validators.
pub struct Slot<'a> {
    partial: &'a mut dyn Any,
    child: for<'s> fn(&'s mut dyn Any, &str) -> Option<Slot<'s>>,
    assign: fn(&mut dyn Any, &mut dyn Any),
    refresh: fn(&mut dyn Any, &Value),
}

impl<'a> Slot<'a> {
    pub fn new<T: PartialModel + 'static>(partial: &'a mut T::Partial) -> Self {
        Self {
            partial,
            child: |partial, key| T::child_slot(partial.downcast_mut()?, key),
            refresh: |partial, raw| {
                if let Ok(value) = T::Partial::deserialize(raw) {
                    *partial.downcast_mut::<T::Partial>().unwrap() = value;
                }
            },
            assign: |partial, full| {
                if let Some(value) = full.downcast_mut::<Option<T>>() {
                    *partial.downcast_mut::<T::Partial>().unwrap() =
                        value.take().unwrap().into_partial();
                }
            },
        }
    }

    pub fn field<T: PartialModel + 'static>(value: &'a mut T::Field) -> Option<Slot<'a>> {
        let value = value as &mut dyn Any;
        // Option<T> already has a nullable partial. Other field types add
        // an Option around the partial to represent missing keys.
        if value.is::<T::Partial>() {
            T::slot(value.downcast_mut()?)
        } else {
            T::slot(value.downcast_mut::<Option<T::Partial>>()?.as_mut()?)
        }
    }

    pub(crate) fn refresh(self, value: &Value) {
        (self.refresh)(self.partial, value);
    }
    pub fn at<'s>(slot: &'s mut Option<Self>, key: &str) -> Option<Slot<'s>> {
        let slot = slot.as_mut()?;
        (slot.child)(slot.partial, key)
    }
}

// Share one traversal between JSON-only normalization and typed projection.
#[doc(hidden)]
#[macro_export]
macro_rules! __walk_snapshot {
    ($value:ident, $path:ident, $context:ident, $slot:ident, $body:block) => {
        fn prepare_partial(
            $value: &mut $crate::serde_json::Value,
            $path: ::std::option::Option<&[::std::string::String]>,
            $context: &$crate::serde_json::Value,
        ) -> ::std::result::Result<(), ::std::string::String>
        where
            Self: 'static,
        {
            Self::prepare_projection($value, $path, $context, ::std::option::Option::None)
        }
        fn prepare_projection(
            $value: &mut $crate::serde_json::Value,
            $path: ::std::option::Option<&[::std::string::String]>,
            $context: &$crate::serde_json::Value,
            #[allow(unused_mut)] mut $slot: ::std::option::Option<$crate::snapshots::Slot<'_>>,
        ) -> ::std::result::Result<(), ::std::string::String>
        where
            Self: 'static,
        {
            $body
        }
    };
}

/// Validate a closed model using the same route as final output.
pub fn normalize<T>(
    value: &mut Value,
    context: &Value,
    slot: Option<Slot<'_>>,
) -> Result<(), String>
where
    T: InstructMacro + DeserializeOwned + Serialize + 'static,
{
    let mut model = T::deserialize(&*value).map_err(|e| e.to_string())?;
    model.validate_with_context(context)?;
    if let Some(slot) = slot {
        (slot.assign)(slot.partial, &mut Some(model));
    } else {
        *value = serde_json::to_value(model).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Descend into a child container, shortening the path only if that child
/// contains the opening delimiter still being filled by the stream.
pub fn child<T: InstructMacro + 'static>(
    key: &str,
    value: &mut Value,
    path: Option<&[String]>,
    context: &Value,
    slot: Option<Slot<'_>>,
) -> Result<(), String> {
    if value.is_object() || value.is_array() {
        let tail = child_path(key, path);
        T::prepare_projection(value, tail, context, slot).map_err(|e| format!("{key}: {e}"))?;
    }
    Ok(())
}

pub fn child_path<'a>(key: &str, path: Option<&'a [String]>) -> Option<&'a [String]> {
    let (head, tail) = path?.split_first()?;
    (head == key).then_some(tail)
}

/// A string prefix may name a different variant from the finished tag.
pub fn discriminator<'a>(value: &'a Value, key: &str, path: Option<&[String]>) -> Option<&'a str> {
    if child_path(key, path).is_some() {
        return None;
    }
    value.get(key)?.as_str()
}

/// Temporarily set aside named fields, so a flattened model or map only
/// visits the fields Serde will pass to it. Restore siblings on error too.
pub fn flattened<T: InstructMacro + 'static>(
    value: &mut Value,
    claimed: &[&str],
    path: Option<&[String]>,
    context: &Value,
    slot: Option<Slot<'_>>,
) -> Result<(), String> {
    let Some(map) = value.as_object_mut() else {
        return Ok(());
    };
    let siblings = claimed
        .iter()
        .filter_map(|k| map.remove_entry(*k))
        .collect::<Vec<_>>();
    // The flattened model has no separate closing delimiter.
    let result = T::prepare_projection(value, Some(path.unwrap_or_default()), context, slot);
    if let Some(map) = value.as_object_mut() {
        map.extend(siblings);
    }
    result
}
