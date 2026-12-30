//! Ports of `libraries/fc/tests/io/varint_tests.cpp` and
//! `libraries/fc/tests/io/stream_tests.cpp`.
//!
//! - Boost suite `varint_tests`: `test_unsigned`, `test_limits`.
//! - Boost suite `stream_tests`: `stringstream_test`,
//!   `buffered_stringstream_test`, `fstream_test`, `buffered_fstream_test`.
//!
//! The C++ `fc::unsigned_int` is [`fc_io::varint::UnsignedInt`], the streams
//! are [`fc_io::sstream::StringStream`], [`fc_io::buffered_iostream`] and
//! [`fc_io::fstream`], and temp files come from [`platform_os::filesystem`].

use fc_base::variant::Variant;
use fc_io::buffered_iostream::{BufferedIStream, BufferedOStream};
use fc_io::fstream::{IFStream, OFStream};
use fc_io::iostream::{IStream, OStream};
use fc_io::json;
use fc_io::raw::{self, Error as PackError};
use fc_io::sstream::StringStream;
use fc_io::varint::UnsignedInt;
use platform_os::filesystem::TempFile;
use std::fs;
use std::io::Read;

// ---------------------------------------------------------------------------
// varint_tests.cpp

const UINT_LENGTH: usize = 1 + 5 * 1 + 3 * 2 + 3 * 3 + 3 * 4 + 2 * 5 + 3 * 6 + 3 * 7 + 3 * 8 + 3 * 9 + 2 * 10;

/// The C++ octal escapes, transcribed to hex.
const EXPECTED_UINTS: &[u8] = b"\
\x1e\
\x00\x01\x02\x10\x7f\
\x80\x01\x80\x02\xff\x7f\
\x80\x80\x01\x80\x80\x02\xff\xff\x7f\
\x80\x80\x80\x01\x80\x80\x80\x02\xff\xff\xff\x7f\
\x80\x80\x80\x80\x01\
\xaa\xd5\xaa\xd5\x0a\
\x80\x80\x80\x80\x80\x01\
\x80\x80\x80\x80\x80\x02\
\xff\xff\xff\xff\xff\x7f\
\x80\x80\x80\x80\x80\x80\x01\
\x80\x80\x80\x80\x80\x80\x02\
\xff\xff\xff\xff\xff\xff\x7f\
\x80\x80\x80\x80\x80\x80\x80\x01\
\x80\x80\x80\x80\x80\x80\x80\x02\
\xff\xff\xff\xff\xff\xff\xff\x7f\
\x80\x80\x80\x80\x80\x80\x80\x80\x01\
\x80\x80\x80\x80\x80\x80\x80\x80\x02\
\xff\xff\xff\xff\xff\xff\xff\xff\x7f\
\x80\x80\x80\x80\x80\x80\x80\x80\x80\x01\
\xff\xff\xff\xff\xff\xff\xff\xff\xff\x01";

fn test_u() -> Vec<u64> {
    vec![
        0,                    // \0
        1,                    // \1
        2,                    // \2
        0x10,                 // \020
        0x7f,                 // \177
        0x80,                 // \200\1
        0x100,                // \200\2
        0x3fff,               // \377\177
        0x4000,               // \200\200\1
        0x8000,               // \200\200\2
        0x1fffff,             // \377\377\177
        0x200000,             // \200\200\200\1
        0x400000,             // \200\200\200\2
        0xfffffff,            // \377\377\377\177
        0x10000000,           // \200\200\200\200\1
        0xaaaaaaaa,           // \252\325\252\325\012
        0x800000000,          // \200\200\200\200\200\1
        0x1000000000,         // \200\200\200\200\200\2
        0x3ffffffffff,        // \377\377\377\377\377\177
        0x40000000000,        // \200\200\200\200\200\200\1
        0x80000000000,        // \200\200\200\200\200\200\2
        0x1ffffffffffff,      // \377\377\377\377\377\377\177
        0x2000000000000,      // \200\200\200\200\200\200\200\1
        0x4000000000000,      // \200\200\200\200\200\200\200\2
        0xffffffffffffff,     // \377\377\377\377\377\377\377\177
        0x100000000000000,    // \200\200\200\200\200\200\200\200\1
        0x200000000000000,    // \200\200\200\200\200\200\200\200\2
        0x7fffffffffffffff,   // \377\377\377\377\377\377\377\377\177
        0x8000000000000000,   // \200\200\200\200\200\200\200\200\200\1
        0xffffffffffffffff,   // \377\377\377\377\377\377\377\377\377\1
    ]
}

#[test]
fn test_unsigned() {
    let test_u: Vec<UnsignedInt> = test_u().into_iter().map(UnsignedInt::new).collect();

    let packed_u = raw::pack_with_depth(&test_u, 3).expect("the vector packs");
    assert_eq!(UINT_LENGTH, packed_u.len());
    assert_eq!(EXPECTED_UINTS, &packed_u[..]);

    let unpacked_u: Vec<UnsignedInt> =
        raw::unpack_with_depth(&packed_u, 3).expect("the vector unpacks");
    assert_eq!(test_u.len(), unpacked_u.len());
    for (i, expected) in test_u.iter().enumerate() {
        assert_eq!(expected.0, unpacked_u[i].0, "value {i}");
    }

    // fc::variant converts each unsigned_int to a uint64.
    let as_variant = Variant::Array(test_u.iter().map(|u| Variant::Uint64(u.0)).collect());
    let json_u = json::to_string(&as_variant).expect("the vector stringifies");
    assert_eq!(
        "[0,1,2,16,127,128,256,16383,16384,32768,2097151,2097152,4194304,268435455,268435456,2863311530,\
\"34359738368\",\"68719476736\",\"4398046511103\",\"4398046511104\",\
\"8796093022208\",\"562949953421311\",\"562949953421312\",\
\"1125899906842624\",\"72057594037927935\",\"72057594037927936\",\
\"144115188075855872\",\"9223372036854775807\",\"9223372036854775808\",\
\"18446744073709551615\"]",
        json_u
    );
    let unjson_u: Vec<u64> = json::from_string(&json_u)
        .expect("the JSON parses")
        .as_value(3)
        .expect("the JSON is a vector of numbers");
    assert_eq!(test_u.len(), unjson_u.len());
    for (i, expected) in test_u.iter().enumerate() {
        assert_eq!(*expected, unjson_u[i], "json value {i}");
    }
}

#[test]
fn test_limits() {
    // = 2^64
    let overflow: &[u8] = b"\x80\x80\x80\x80\x80\x80\x80\x80\x80\x02";
    let overlong: &[u8] = b"\x80\x80\x80\x80\x80\x80\x80\x80\xc0\x80\x01";

    assert!(matches!(
        raw::unpack_with_depth::<UnsignedInt>(overflow, 3),
        Err(PackError::Overflow)
    ));
    assert!(matches!(
        raw::unpack_with_depth::<UnsignedInt>(overlong, 3),
        Err(PackError::Overflow)
    ));
}

// ---------------------------------------------------------------------------
// stream_tests.cpp

#[test]
fn stringstream_test() {
    // "Hello" with length 6 includes the trailing \0.
    let constant: &[u8] = b"Hello\0";
    let writable: &[u8] = b"World";
    let mut in1 = StringStream::from_bytes(constant);
    let mut in2 = StringStream::from_bytes(writable);
    let mut out = StringStream::new();

    let mut buf = [0u8; 15];
    buf[0] = b'w';
    in2.writesome(&buf[..1]).expect("writes into in2");

    assert_eq!(in1.readsome(&mut buf[..3]).unwrap(), 3);
    assert_eq!(out.writesome(&buf[..3]).unwrap(), 3);
    assert_eq!(in1.peek().unwrap(), b'l');
    assert_eq!(in1.readsome(&mut buf[..4]).unwrap(), 3);
    assert_eq!(buf[2], b'\0');
    assert_eq!(out.writesome(&buf[..2]).unwrap(), 2);
    buf[0] = b' ';
    out.writesome(&buf[..1]).unwrap();
    assert!(in1.readsome(&mut buf[..3]).is_err());
    assert_eq!(in2.readsome(&mut buf[..6]).unwrap(), 5);
    assert_eq!(out.writesome(&buf[..5]).unwrap(), 5);
    assert!(in2.readsome(&mut buf[..3]).is_err());

    assert_eq!(out.str(), "Hello world");
    assert!(in1.peek().is_err());
    assert!(in1.eof());
    assert!(in2.readsome(&mut buf[..3]).is_err());
    // The C++ has `// BOOST_CHECK( in2.eof() ); // fails, apparently readsome
    // doesn't set eof`, so it does not check it either.
}

#[test]
fn buffered_stringstream_test() {
    let constant: &[u8] = b"Hello\0";
    let writable: &[u8] = b"World";
    let mut raw_in2 = StringStream::from_bytes(writable);
    let mut buf = [0u8; 15];
    buf[0] = b'w';
    raw_in2.writesome(&buf[..1]).expect("writes into in2");

    let mut bin1 = BufferedIStream::new(StringStream::from_bytes(constant));
    let mut bin2 = BufferedIStream::new(raw_in2);
    let mut bout = BufferedOStream::new(StringStream::new());

    assert_eq!(bin1.readsome(&mut buf[..3]).unwrap(), 3);
    assert_eq!(bout.writesome(&buf[..3]).unwrap(), 3);
    assert_eq!(bin1.peek().unwrap(), b'l');
    assert_eq!(bin1.readsome(&mut buf[..4]).unwrap(), 3);
    assert_eq!(buf[2], b'\0');
    assert_eq!(bout.writesome(&buf[..2]).unwrap(), 2);
    buf[0] = b' ';
    bout.writesome(&buf[..1]).unwrap();
    assert!(bin1.readsome(&mut buf[..3]).is_err());
    assert_eq!(bin2.readsome(&mut buf[..6]).unwrap(), 5);
    assert_eq!(bout.writesome(&buf[..5]).unwrap(), 5);
    assert!(bin2.readsome(&mut buf[..3]).is_err());

    bout.flush().unwrap();

    assert_eq!(bout.get_ref().str(), "Hello world");
}

/// Create an empty temp file and return it.
fn temp_file() -> TempFile {
    TempFile::in_temp_directory(true).expect("a temp file")
}

#[test]
fn fstream_test() {
    let inf1 = temp_file();
    let inf2 = temp_file();
    let outf = temp_file();

    // The C++ opens each path with std::fstream and writes the raw bytes,
    // including the trailing NUL of "Hello".
    fs::write(inf1.path().unwrap(), b"Hello\0").unwrap();
    fs::write(inf2.path().unwrap(), b"world").unwrap();
    fs::write(outf.path().unwrap(), b"").unwrap();

    let mut in1 = IFStream::from_path(inf1.path().unwrap()).unwrap();
    let mut in2 = IFStream::from_path(inf2.path().unwrap()).unwrap();
    let mut out = OFStream::from_path(outf.path().unwrap()).unwrap();

    let mut buf = [0u8; 15];
    assert_eq!(in1.readsome(&mut buf[..3]).unwrap(), 3);
    assert_eq!(out.writesome(&buf[..3]).unwrap(), 3);
    assert_eq!(in1.readsome(&mut buf[..4]).unwrap(), 3);
    assert_eq!(buf[2], b'\0');
    assert_eq!(out.writesome(&buf[..2]).unwrap(), 2);
    buf[0] = b' ';
    out.writesome(&buf[..1]).unwrap();
    assert!(in1.readsome(&mut buf[..3]).is_err());
    assert_eq!(in2.readsome(&mut buf[..6]).unwrap(), 5);
    assert_eq!(out.writesome(&buf[..5]).unwrap(), 5);
    assert!(in2.readsome(&mut buf[..3]).is_err());

    {
        out.close().unwrap();
        let mut test = fs::File::open(outf.path().unwrap()).unwrap();
        test.read_exact(&mut buf[..11]).unwrap();
        assert_eq!(&buf[..11], b"Hello world");
        // The C++ checks that the next read fails at end of file.
        assert_eq!(test.read(&mut buf[..11]).unwrap(), 0);
    }

    assert!(in1.eof());
    assert!(in2.eof());
}

#[test]
fn buffered_fstream_test() {
    let inf1 = temp_file();
    let inf2 = temp_file();
    let outf = temp_file();

    fs::write(inf1.path().unwrap(), b"Hello\0").unwrap();
    fs::write(inf2.path().unwrap(), b"world").unwrap();
    fs::write(outf.path().unwrap(), b"").unwrap();

    let mut bin1 = BufferedIStream::new(IFStream::from_path(inf1.path().unwrap()).unwrap());
    let mut bin2 = BufferedIStream::new(IFStream::from_path(inf2.path().unwrap()).unwrap());
    let mut bout = BufferedOStream::new(OFStream::from_path(outf.path().unwrap()).unwrap());

    let mut buf = [0u8; 15];

    assert_eq!(bin1.readsome(&mut buf[..3]).unwrap(), 3);
    assert_eq!(bout.writesome(&buf[..3]).unwrap(), 3);
    assert_eq!(bin1.peek().unwrap(), b'l');
    assert_eq!(bin1.readsome(&mut buf[..4]).unwrap(), 3);
    assert_eq!(buf[2], b'\0');
    assert_eq!(bout.writesome(&buf[..2]).unwrap(), 2);
    buf[0] = b' ';
    bout.writesome(&buf[..1]).unwrap();
    assert!(bin1.readsome(&mut buf[..3]).is_err());
    assert_eq!(bin2.readsome(&mut buf[..6]).unwrap(), 5);
    assert_eq!(bout.writesome(&buf[..5]).unwrap(), 5);
    assert!(bin2.readsome(&mut buf[..3]).is_err());

    {
        bout.close().unwrap();
        let mut test = fs::File::open(outf.path().unwrap()).unwrap();
        test.read_exact(&mut buf[..11]).unwrap();
        assert_eq!(&buf[..11], b"Hello world");
        assert_eq!(test.read(&mut buf[..11]).unwrap(), 0);
    }
}
