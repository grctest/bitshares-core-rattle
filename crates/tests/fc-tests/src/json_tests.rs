//! Port of `libraries/fc/tests/io/json_tests.cpp`.
//!
//! Boost suite `json_tests`: `imbalanced_test`, `structured_test`,
//! `precision_test`, `recursion_test` and `rethrow_test`.
//!
//! The C++ `fc::json` is [`fc_io::json`], and `fc::variant` is
//! [`fc_base::variant::Variant`].

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::variant::{OutputFormatting, Variant, VariantType, Variants, DEFAULT_MAX_RECURSION_DEPTH};
use fc_base::variant_object::{MutableVariantObject, VariantObject};
use fc_io::buffered_iostream::BufferedIStream;
use fc_io::fstream::IFStream;
use fc_io::json::{self, Error, ParseType};
use fc_io::sstream::StringStream;
use platform_os::filesystem::TempFile;
use std::fs;

fn temp_file() -> TempFile {
    TempFile::in_temp_directory(true).expect("a temp file")
}

/// The C++ turns `'` into `"` and `\1` into `\0`, to keep the table readable.
fn replace_some(text: &mut String) {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\u{1}' => out.push('\0'),
            '\'' => out.push('"'),
            other => out.push(other),
        }
    }
    *text = out;
}

fn test_fail_string(text: &str) {
    match json::from_string(text) {
        Ok(_) => panic!("json::from_string('{text}') failed"),
        Err(Error::Parse(_)) | Err(Error::Eof(_)) => {}
        Err(other) => panic!("unexpected error for '{text}': {other:?}"),
    }
}

fn test_fail_stream(text: &str) {
    let file = temp_file();
    fs::write(file.path().unwrap(), text.as_bytes()).unwrap();

    let mut input = BufferedIStream::new(IFStream::from_path(file.path().unwrap()).unwrap());
    match json::from_stream(&mut input) {
        Ok(_) => panic!("json::from_stream('{text}') failed using ifstream"),
        Err(Error::Parse(_)) | Err(Error::Eof(_)) => {}
        Err(other) => panic!("unexpected error for '{text}': {other:?}"),
    }

    let mut input = BufferedIStream::new(StringStream::from_string(text));
    match json::from_stream(&mut input) {
        Ok(_) => panic!("json::from_stream('{text}') failed using stringstream"),
        Err(Error::Parse(_)) | Err(Error::Eof(_)) => {}
        Err(other) => panic!("unexpected error for '{text}': {other:?}"),
    }
}

fn test_fail_file(text: &str) {
    let file = temp_file();
    fs::write(file.path().unwrap(), text.as_bytes()).unwrap();
    match json::from_file(file.path().unwrap()) {
        Ok(_) => panic!("json::from_file('{text}') failed"),
        Err(Error::Parse(_)) | Err(Error::Eof(_)) => {}
        Err(other) => panic!("unexpected error for '{text}': {other:?}"),
    }
}

#[test]
fn imbalanced_test() {
    let open40 = "[".repeat(40);
    let close40 = "]".repeat(40);
    let open80 = format!("{open40}{open40}");
    let close80 = format!("{close40}{close40}");
    let tests: Vec<String> = vec![
        // for easier handling and better readability, in the following test
        // strings ' is used instead of " and \1 instead of \0
        "".into(),
        "{".into(),
        "{'".into(),
        "{'}".into(),
        "{'a'".into(),
        "{'a':".into(),
        "{'a':5".into(),
        "[".into(),
        "['".into(),
        "[']".into(),
        "[ 13".into(),
        "' end".into(),
        "{ 13: }".into(),
        "\u{1}".into(),
        "{\u{1}".into(),
        "{\u{1}}".into(),
        "{'\u{1}".into(),
        "{'\u{1}}".into(),
        "{'a'\u{1}".into(),
        "{'a'\u{1}}".into(),
        "{'a': \u{1}".into(),
        "{'a': \u{1}}".into(),
        "[\u{1}".into(),
        "[\u{1}]".into(),
        "['\u{1}".into(),
        "['\u{1}]".into(),
        "[ 13\u{1}".into(),
        "[ 13\u{1}]".into(),
        "' end\u{1}".into(),
        format!(
            "{open80}'{close80}{close80}',{open80}{open80}{close80}{close80}{close80}"
        ),
    ];

    for mut test in tests {
        replace_some(&mut test);
        test_fail_string(&test);
        test_fail_stream(&test);
        test_fail_file(&test);
    }
}

/// The C++ `equal`, which normalizes positive int64 to uint64 and compares a
/// double with a string numerically.
fn equal(a: &Variant, b: &Variant) -> bool {
    let mut a_type = a.get_type();
    let mut b_type = b.get_type();
    if a_type == VariantType::Int64 && a.as_int64().unwrap() > 0 {
        a_type = VariantType::Uint64;
    }
    if b_type == VariantType::Int64 && b.as_int64().unwrap() > 0 {
        b_type = VariantType::Uint64;
    }
    if a_type != b_type {
        if (a_type == VariantType::Double && b_type == VariantType::String)
            || (a_type == VariantType::String && b_type == VariantType::Double)
        {
            return a.as_double().unwrap() == b.as_double().unwrap();
        }
        return false;
    }
    match a_type {
        VariantType::Null => true,
        VariantType::Int64 => a.as_int64().unwrap() == b.as_int64().unwrap(),
        VariantType::Uint64 => a.as_uint64().unwrap() == b.as_uint64().unwrap(),
        VariantType::Double => a.as_double().unwrap() == b.as_double().unwrap(),
        VariantType::Bool => a.as_bool().unwrap() == b.as_bool().unwrap(),
        VariantType::String => a.as_string().unwrap() == b.as_string().unwrap(),
        VariantType::Array => {
            let a_items = a.get_array().unwrap();
            let b_items = b.get_array().unwrap();
            if a_items.len() != b_items.len() {
                false
            } else {
                a_items.iter().zip(b_items.iter()).all(|(x, y)| equal(x, y))
            }
        }
        VariantType::Object => {
            let a_obj = a.get_object().unwrap();
            let b_obj = b.get_object().unwrap();
            if a_obj.size() != b_obj.size() {
                return false;
            }
            for entry in a_obj.iter() {
                match b_obj.find(entry.key()) {
                    None => return false,
                    Some(other) => {
                        if !equal(entry.value(), other.value()) {
                            return false;
                        }
                    }
                }
            }
            true
        }
        VariantType::Blob => panic!("Unsupported variant type: blob_type"),
    }
}

fn test_recursive(v: &Variant) {
    let text = json::to_string(v).expect("serializes");
    assert!(json::is_valid(&text).unwrap());
    assert!(!json::is_valid(&format!("{text} ")).unwrap());

    let pretty = json::to_pretty_string(v).expect("pretty prints");
    assert!(json::is_valid(&pretty).unwrap());
    assert!(!json::is_valid(&format!("{pretty} ")).unwrap());

    let file = temp_file();
    json::save_to_file_with(
        v,
        file.path().unwrap(),
        false,
        OutputFormatting::StringifyLargeIntsAndDoubles,
        DEFAULT_MAX_RECURSION_DEPTH,
    )
    .expect("saves");

    let mut list = json::variants_from_string(&text).expect("parses the list");
    assert_eq!(list.len(), 1);
    assert!(equal(v, &list[0]));

    list = json::variants_from_string(&pretty).expect("parses the pretty list");
    assert_eq!(list.len(), 1);
    assert!(equal(v, &list[0]));

    assert!(equal(v, &json::from_string(&format!("{text} ")).unwrap()));
    assert!(equal(v, &json::from_string(&format!("{pretty} ")).unwrap()));
    assert!(equal(v, &json::from_file(file.path().unwrap()).unwrap()));

    match v.get_type() {
        VariantType::Array => {
            for item in v.get_array().unwrap() {
                test_recursive(item);
            }
        }
        VariantType::Object => {
            for entry in v.get_object().unwrap().iter() {
                test_recursive(entry.value());
            }
        }
        _ => {}
    }
}

#[test]
fn structured_test() {
    let v_empty_obj = Variant::Object(VariantObject::new());
    let v_empty_array = Variant::Array(Vec::new());
    let v_null = Variant::Null;
    let v_true = Variant::Bool(true);
    let v_false = Variant::Bool(false);
    let v_empty_str = Variant::String(String::new());
    let v_str = Variant::String("false".into());
    // The C++ casts, quirks included: several "uint*" values are built from
    // int8_t/int16_t/int32_t.
    let v_int8_1 = Variant::Int64(1i8 as i64);
    let v_int8_2 = Variant::Int64(-2i8 as i64);
    let v_uint8_1 = Variant::Int64(1i8 as i64);
    let v_int16_1 = Variant::Int64(1i16 as i64);
    let v_int16_2 = Variant::Int64(-2i16 as i64);
    let v_uint16_1 = Variant::Int64(1i16 as i64);
    let v_int32_1 = Variant::Int64(1i32 as i64);
    let v_int32_2 = Variant::Int64(-2i32 as i64);
    let v_uint32_1 = Variant::Int64(1i32 as i64);
    let v_int64_1 = Variant::Int64(1i8 as i64);
    let v_int64_2 = Variant::Int64(-2i8 as i64);
    let v_uint64_1 = Variant::Int64(1i8 as i64);
    let v_float_1 = Variant::Double(0.0f32 as f64);
    let v_float_2 = Variant::Double(-2.0f32 as f64);
    let v_double_1 = Variant::Double(0.0);
    let v_double_2 = Variant::Double(-2.0);
    let v_small_array = Variant::Array(vec![
        v_empty_obj.clone(),
        v_empty_array.clone(),
        v_null.clone(),
        v_true.clone(),
        v_false.clone(),
        v_empty_str.clone(),
    ]);
    let mut v_small_obj = MutableVariantObject::new();
    v_small_obj
        .set("", v_empty_str.clone())
        .set("1", v_empty_array.clone())
        .set("2", v_null.clone())
        .set("a", v_true.clone())
        .set("b", v_false.clone())
        .set("x", v_small_array.clone())
        .set("y", v_empty_obj.clone());
    let v_small_obj = v_small_obj.into_object();
    let mut v_big_array = Variant::Array(vec![
        v_empty_obj.clone(),
        v_empty_array.clone(),
        v_null.clone(),
        v_true.clone(),
        v_false.clone(),
        v_empty_str.clone(),
        v_str.clone(),
        v_int8_1.clone(),
        v_int8_2.clone(),
        v_uint8_1.clone(),
        v_int16_1.clone(),
        v_int16_2.clone(),
        v_uint16_1.clone(),
        v_int32_1.clone(),
        v_int32_2.clone(),
        v_uint32_1.clone(),
        v_int64_1.clone(),
        v_int64_2.clone(),
        v_uint64_1.clone(),
        v_float_1.clone(),
        v_float_2.clone(),
        v_double_1.clone(),
        v_double_2.clone(),
        v_small_array.clone(),
        Variant::Object(v_small_obj.clone()),
    ]);
    let mut v_big_obj = MutableVariantObject::new();
    v_big_obj
        .set("v_empty_obj", v_empty_obj)
        .set("v_empty_array", v_empty_array)
        .set("v_null", v_null)
        .set("v_true", v_true)
        .set("v_false", v_false)
        .set("v_empty_str", v_empty_str)
        .set("v_str", v_str)
        .set("v_int8_1", v_int8_1)
        .set("v_int8_2", v_int8_2)
        .set("v_uint8_1", v_uint8_1)
        .set("v_int16_1", v_int16_1)
        .set("v_int16_2", v_int16_2)
        .set("v_uint16_1", v_uint16_1)
        .set("v_int32_1", v_int32_1)
        .set("v_int32_2", v_int32_2)
        .set("v_uint32_1", v_uint32_1)
        .set("v_int64_1", v_int64_1)
        .set("v_int64_2", v_int64_2)
        .set("v_uint64_1", v_uint64_1)
        .set("v_float_1", v_float_1)
        .set("v_float_2", v_float_2)
        .set("v_double_1", v_double_1)
        .set("v_double_2", v_double_2)
        .set("v_small_array", v_small_array)
        .set("v_small_obj", Variant::Object(v_small_obj));
    let v_big_obj = Variant::Object(v_big_obj.into_object());
    if let Variant::Array(items) = &mut v_big_array {
        items.push(v_big_obj);
    }

    test_recursive(&v_big_array);
}

#[test]
fn precision_test() {
    assert_eq!(
        "\"4294967296\"",
        json::to_string(&Variant::Int64(0x100000000)).unwrap()
    );
    assert_eq!(
        "\"-4294967296\"",
        json::to_string(&Variant::Int64(-0x100000000)).unwrap()
    );
    let half = json::to_string(&Variant::Double(0.5)).unwrap();
    assert_eq!(half.as_bytes()[0], b'"');
    assert_eq!(half.as_bytes()[half.len() - 1], b'"');
    let mut half = half[1..half.len() - 1].to_string();
    while half.ends_with('0') {
        half.pop();
    }
    assert_eq!("0.5", half);
}

#[test]
fn recursion_test() {
    let ten_levels = "[[[[[[[[[[]]]]]]]]]]";
    let nested = json::from_string(ten_levels).unwrap();
    assert!(matches!(
        json::from_string_with(ten_levels, ParseType::Legacy, 9),
        Err(Error::Parse(_))
    ));

    let back = json::to_string(&nested).unwrap();
    assert_eq!(ten_levels, back);
    assert!(matches!(
        json::to_string_with(
            &nested,
            OutputFormatting::StringifyLargeIntsAndDoubles,
            9
        ),
        Err(Error::Assert(_))
    ));
}

#[test]
fn rethrow_test() {
    let mut biggie: Variants = Vec::new();
    for _ in 0..250 {
        let tmp = Variant::Array(std::mem::take(&mut biggie));
        biggie.reserve(1);
        biggie.push(tmp);
    }

    // FC_RETHROW_EXCEPTIONS, FC_LOG_AND_RETHROW, FC_CAPTURE_LOG_AND_RETHROW
    // and FC_CAPTURE_AND_RETHROW keep the exception's type; the port's
    // dynamic copy/rethrow primitives do the same. FC_CAPTURE_AND_LOG
    // swallows it. The logging itself is not ported.
    let thrown = Exception::from_kind(ExceptionKind::UnknownHost);
    assert!(matches!(
        thrown.dynamic_rethrow_exception().kind(),
        ExceptionKind::UnknownHost
    ));
    assert!(matches!(
        thrown.dynamic_copy_exception().kind(),
        ExceptionKind::UnknownHost
    ));
    let logged = thrown.dynamic_copy_exception();
    assert!(matches!(logged.kind(), ExceptionKind::UnknownHost));

    // The detail report has to survive the deep object, as the C++ logging
    // macros require ("CAPTURE_AND_LOG should never throw again").
    let mut with_log = Exception::from_kind(ExceptionKind::UnknownHost);
    with_log.append_log(fc_base::exception::LogMessage::with_data(
        fc_base::exception::LogContext::new(),
        "Argh! ${biggie}",
        fc_base::exception::data(&[("biggie", Variant::Array(biggie))]),
    ));
    let detail = with_log.to_detail_string();
    assert!(detail.contains("unknown_host_exception"));
}
