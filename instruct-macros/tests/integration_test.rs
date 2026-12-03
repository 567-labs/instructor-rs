use instruct_macros::{validate, InstructMacro};
use instruct_macros_types::{
    EnumInfo, InstructMacro, InstructMacroResult::*, Parameter, ParameterInfo, StructInfo,
};

fn record(name: &str, description: &str, parameters: Vec<Parameter>) -> StructInfo {
    StructInfo {
        name: name.into(),
        description: description.into(),
        parameters,
        is_optional: false,
        is_list: false,
    }
}

fn field(name: &str, ty: &str, comment: &str) -> Parameter {
    Parameter::Field(ParameterInfo {
        name: name.into(),
        r#type: ty.into(),
        comment: comment.into(),
        is_optional: false,
        is_list: false,
    })
}

#[test]
fn test_string_conversion() {
    #[derive(InstructMacro)]
    #[description("Text")]
    struct Pair {
        #[description(
            "Spans \
            three \
            lines"
        )]
        field1: String,
        #[description("Borrowed")]
        field2: str,
    }
    let fields = vec![
        field("field1", "String", "Spans three lines"),
        field("field2", "str", "Borrowed"),
    ];
    assert_eq!(Pair::get_info(), Struct(record("Pair", "Text", fields)));
}

#[derive(InstructMacro)]
struct User {
    #[validate(custom = "validate_uppercase")]
    name: String,
    status: Status,
}

#[validate]
fn validate_uppercase(name: &String) -> Result<String, String> {
    if name.chars().any(char::is_lowercase) {
        return Err(format!("Uppercase required for {name}"));
    }
    Ok(name.to_uppercase())
}

#[test]
fn test_validation_macro() {
    for name in ["JoHn DoE", "JOHN DOE", "straße", "Σ", "雪", ""] {
        let user = User {
            name: name.into(),
            status: Status::Active,
        };
        let error = (name != name.to_uppercase())
            .then(|| format!("Validation failed for field 'name': Uppercase required for {name}"));
        assert_eq!(user.validate().err(), error);
    }
}

#[test]
fn test_nested_struct_macro() {
    #[derive(InstructMacro)]
    struct Address {
        street: String,
        city: String,
    }
    #[derive(InstructMacro)]
    struct Resident {
        name: String,
        age: u8,
        address: Address,
    }
    let address = vec![field("street", "String", ""), field("city", "String", "")];
    let user = vec![
        field("name", "String", ""),
        field("age", "u8", ""),
        Parameter::Struct(record("address", "", address)),
    ];
    assert_eq!(Resident::get_info(), Struct(record("Resident", "", user)));
}

fn status(title: &str) -> EnumInfo {
    EnumInfo {
        title: title.into(),
        r#enum: ["Active", "Inactive", "Pending"].map(String::from).into(),
        r#type: "Status".into(),
        description: "Account status".into(),
        is_optional: false,
        is_list: false,
    }
}

#[derive(InstructMacro)]
#[allow(dead_code)]
/// Fallback description
#[description = "Account"]
#[description("status")]
enum Status {
    Active,
    Inactive,
    Pending,
}

#[test]
fn test_single_enum() {
    assert_eq!(Status::get_info(), Enum(status("Status")));
}

#[test]
fn test_enum_as_struct_property() {
    let fields = vec![
        field("name", "String", ""),
        Parameter::Enum(status("status")),
    ];
    assert_eq!(User::get_info(), Struct(record("User", "", fields)));
}
