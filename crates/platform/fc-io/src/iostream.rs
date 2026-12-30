//! Port of `libraries/fc/include/fc/io/iostream.hpp` and
//! `libraries/fc/src/io/iostream.cpp`.
//!
//! The C++ classes are virtual interfaces: `fc::istream`, `fc::ostream` and
//! `fc::iostream`, implemented by `stringstream`, the buffered streams and the
//! stdio globals. Rattle has traits instead, so this module defines
//! [`IStream`], [`OStream`] and [`IOStream`].
//!
//! Not ported, and why:
//!
//! - The `cin`, `cout` and `cerr` globals and the `cin_buffer` thread behind
//!   `cin`. They need `fc::thread`, promises and a Boost mutex, and Rattle has
//!   no process-global stdin/stdout objects. Code wraps its own handle in
//!   `IStream`/`OStream` instead.
//! - The `std::shared_ptr<char>` overloads. They are ownership adapters for
//!   C++ callers, not stream behavior.
//! - The `operator>>` overloads. Only `>> char` and `>> std::string` are
//!   defined in `iostream.cpp`; the rest are declared and never defined, and
//!   `>> std::string` asserts "not implemented". `>> char` is
//!   [`IStream::get`].

use std::fmt::Display;
use std::io;

/// `fc::istream`: a cooperatively blocking input stream.
pub trait IStream {
    /// Read at least one byte, or fail. Returns how many bytes were read.
    ///
    /// `Ok(0)` means that no byte is available right now; the C++
    /// `readsome` is allowed to return that too.
    fn readsome(&mut self, buf: &mut [u8]) -> io::Result<usize>;

    /// Read exactly `buf.len()` bytes, implemented in terms of
    /// [`readsome`](Self::readsome).
    ///
    /// C++ loops forever when `readsome` keeps returning 0; this returns
    /// `UnexpectedEof` instead.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let n = self.readsome(&mut buf[done..])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "istream: readsome returned no bytes",
                ));
            }
            done = done.saturating_add(n);
        }
        Ok(())
    }

    /// The C++ `get()`: read one byte.
    fn get(&mut self) -> io::Result<u8> {
        let mut c = [0u8; 1];
        self.read(&mut c)?;
        Ok(c[0])
    }
}

/// `fc::ostream`: a cooperatively blocking output stream.
pub trait OStream {
    /// Write at least one byte, or fail. Returns how many bytes were written.
    fn writesome(&mut self, buf: &[u8]) -> io::Result<usize>;

    fn close(&mut self) -> io::Result<()>;

    fn flush(&mut self) -> io::Result<()>;

    /// The C++ `put(char)`.
    fn put(&mut self, c: u8) -> io::Result<()> {
        self.write(&[c])
    }

    /// Write all of `buf`, implemented in terms of
    /// [`writesome`](Self::writesome).
    ///
    /// C++ loops forever when `writesome` keeps returning 0; this returns
    /// `WriteZero` instead.
    ///
    /// The `char (&)[N]` template overload of `operator<<` is
    /// `write(&array)`: all `N` bytes, including a terminating NUL.
    fn write(&mut self, buf: &[u8]) -> io::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let n = self.writesome(&buf[done..])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "ostream: writesome returned no bytes",
                ));
            }
            done = done.saturating_add(n);
        }
        Ok(())
    }
}

/// `operator<<(ostream&, const std::string&)` and
/// `operator<<(ostream&, const char*)`.
pub fn write_str<O: OStream + ?Sized>(o: &mut O, v: &str) -> io::Result<()> {
    o.write(v.as_bytes())
}

/// The `operator<<` overloads for `char`, `int8_t` and `uint8_t`.
///
/// C++ sends those through the character overload (or, for the 8-bit
/// integers, through `lexical_cast` on a character), so they write one raw
/// byte. `write_display(o, 65u8)` would write `"65"` instead.
pub fn write_byte<O: OStream + ?Sized>(o: &mut O, c: u8) -> io::Result<()> {
    o.write(&[c])
}

/// The `operator<<` overloads that go through `boost::lexical_cast`.
///
/// For integers this matches C++ decimal output exactly. For floats,
/// [`write_f32`]/[`write_f64`] match C++ and this does not: Rust's `Display`
/// prints the shortest round-trip form, while C++ prints six significant
/// digits.
pub fn write_display<O: OStream + ?Sized, T: Display>(o: &mut O, v: T) -> io::Result<()> {
    write_str(o, &v.to_string())
}

/// `operator<<(ostream&, const float&)`: C++ default float formatting, which
/// is `printf("%g")` with precision 6.
pub fn write_f32<O: OStream + ?Sized>(o: &mut O, v: f32) -> io::Result<()> {
    write_str(o, &format_general(v as f64, 6))
}

/// `operator<<(ostream&, const double&)`, as [`write_f32`].
pub fn write_f64<O: OStream + ?Sized>(o: &mut O, v: f64) -> io::Result<()> {
    write_str(o, &format_general(v, 6))
}

/// `fc::iostream`: a stream that is both input and output.
pub trait IOStream: IStream + OStream {}

impl<T: IStream + OStream> IOStream for T {}

/// C++ `getline`: read until `delim`, dropping `\r`, and assign `line` only
/// on success.
///
/// C++'s `std::string` holds arbitrary bytes while a Rust `String` must be
/// UTF-8, so invalid sequences are replaced here. Use
/// [`getline_bytes`] to keep the bytes exactly.
pub fn getline<S: IStream>(stream: &mut S, line: &mut String, delim: u8) -> io::Result<()> {
    let mut bytes = Vec::new();
    getline_bytes(stream, &mut bytes, delim)?;
    *line = String::from_utf8_lossy(&bytes).into_owned();
    Ok(())
}

/// [`getline`] into a byte string, the exact equivalent of the C++
/// `std::string` version.
pub fn getline_bytes<S: IStream>(
    stream: &mut S,
    line: &mut Vec<u8>,
    delim: u8,
) -> io::Result<()> {
    let mut bytes = Vec::new();
    let mut c = stream.get()?;
    loop {
        if c == delim {
            *line = bytes;
            return Ok(());
        }
        if c != b'\r' {
            bytes.push(c);
        }
        c = stream.get()?;
    }
}

impl IStream for &[u8] {
    fn readsome(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.len());
        buf[..n].copy_from_slice(&self[..n]);
        *self = &self[n..];
        Ok(n)
    }
}

impl OStream for Vec<u8> {
    fn writesome(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn close(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<T: IStream> IStream for &mut T {
    fn readsome(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (**self).readsome(buf)
    }
}

impl<T: OStream> OStream for &mut T {
    fn writesome(&mut self, buf: &[u8]) -> io::Result<usize> {
        (**self).writesome(buf)
    }

    fn close(&mut self) -> io::Result<()> {
        (**self).close()
    }

    fn flush(&mut self) -> io::Result<()> {
        (**self).flush()
    }
}

/// C++'s default floating point output: `printf("%g")` with a given number of
/// significant digits.
fn format_general(value: f64, precision: usize) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() { "-inf" } else { "inf" }.to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.to_string();
    }

    let precision = precision.max(1);
    // `%e` rounds to the requested number of significant digits.
    let scientific = format!("{:.*e}", precision - 1, value);
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("LowerExp always writes an exponent");
    let exponent: i32 = exponent
        .parse()
        .expect("LowerExp writes a decimal exponent");

    let negative = mantissa.starts_with('-');
    let mut digits = String::new();
    for c in mantissa.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        }
    }

    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if exponent < -4 || exponent >= precision as i32 {
        // Scientific notation: one digit, then the fraction without trailing
        // zeros, then an exponent of at least two digits.
        out.push_str(&digits[..1]);
        let rest = digits[1..].trim_end_matches('0');
        if !rest.is_empty() {
            out.push('.');
            out.push_str(rest);
        }
        out.push('e');
        out.push(if exponent < 0 { '-' } else { '+' });
        let magnitude = if exponent < 0 { -exponent } else { exponent };
        if magnitude < 10 {
            out.push('0');
        }
        out.push_str(&magnitude.to_string());
    } else {
        // Fixed notation: put the decimal point after `exponent + 1` digits.
        let point = exponent + 1;
        if point <= 0 {
            out.push_str("0.");
            for _ in 0..(-point) {
                out.push('0');
            }
            out.push_str(digits.trim_end_matches('0'));
        } else if point as usize >= digits.len() {
            out.push_str(&digits);
            for _ in digits.len()..point as usize {
                out.push('0');
            }
        } else {
            out.push_str(&digits[..point as usize]);
            let rest = digits[point as usize..].trim_end_matches('0');
            if !rest.is_empty() {
                out.push('.');
                out.push_str(rest);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Yields at most a fixed number of bytes per call.
    struct Trickle {
        data: Vec<u8>,
        pos: usize,
        step: usize,
    }

    impl IStream for Trickle {
        fn readsome(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf
                .len()
                .min(self.step)
                .min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    /// Accepts at most a fixed number of bytes per call.
    struct TrickleSink {
        data: Vec<u8>,
        step: usize,
    }

    impl OStream for TrickleSink {
        fn writesome(&mut self, buf: &[u8]) -> io::Result<usize> {
            let n = buf.len().min(self.step);
            self.data.extend_from_slice(&buf[..n]);
            Ok(n)
        }

        fn close(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Never makes progress.
    struct Stuck;

    impl OStream for Stuck {
        fn writesome(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Ok(0)
        }

        fn close(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn read_loops_until_exactly_filled() {
        let mut stream = Trickle {
            data: b"hello".to_vec(),
            pos: 0,
            step: 2,
        };
        let mut out = [0u8; 5];
        stream.read(&mut out).unwrap();
        assert_eq!(&out, b"hello");
    }

    #[test]
    fn read_reports_eof_and_stops_on_zero() {
        let mut stream = Trickle {
            data: b"hi".to_vec(),
            pos: 0,
            step: 2,
        };
        let mut out = [0u8; 3];
        let error = stream.read(&mut out).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);

        let mut empty: &[u8] = b"";
        assert_eq!(empty.readsome(&mut [0u8; 1]).unwrap(), 0);
    }

    #[test]
    fn get_reads_one_byte() {
        let mut stream: &[u8] = b"xy";
        // `[u8]` has an inherent `get(index)`, so the trait method needs UFCS.
        assert_eq!(IStream::get(&mut stream).unwrap(), b'x');
        assert_eq!(IStream::get(&mut stream).unwrap(), b'y');
        assert!(IStream::get(&mut stream).is_err());
    }

    #[test]
    fn write_loops_until_everything_is_sent() {
        let mut sink = TrickleSink {
            data: Vec::new(),
            step: 2,
        };
        sink.write(b"hello").unwrap();
        sink.put(b'!').unwrap();
        assert_eq!(sink.data, b"hello!");
    }

    #[test]
    fn write_reports_a_stuck_sink() {
        let error = Stuck.write(b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
    }

    #[test]
    fn write_byte_keeps_the_cpp_character_quirk() {
        let mut out = Vec::new();
        write_byte(&mut out, 65).unwrap();
        write_display(&mut out, 65u8).unwrap();
        write_display(&mut out, 65u16).unwrap();
        write_display(&mut out, -7i64).unwrap();
        assert_eq!(out, b"A6565-7");
    }

    #[test]
    fn getline_drops_carriage_returns() {
        let mut stream: &[u8] = b"ab\rcd\nef";
        let mut line = String::new();
        getline(&mut stream, &mut line, b'\n').unwrap();
        assert_eq!(line, "abcd");
        getline(&mut stream, &mut line, b'\n').unwrap_err();
        // A failed getline leaves the output unchanged.
        assert_eq!(line, "abcd");

        let mut rest: &[u8] = b"ef";
        let mut bytes = Vec::new();
        getline_bytes(&mut rest, &mut bytes, b'\n').unwrap_err();
        assert!(bytes.is_empty());

        let mut tail: &[u8] = b"ef\n";
        getline_bytes(&mut tail, &mut bytes, b'\n').unwrap();
        assert_eq!(bytes, b"ef");
    }

    #[test]
    fn getline_custom_delimiter() {
        let mut stream: &[u8] = b"a:b";
        let mut line = Vec::new();
        getline_bytes(&mut stream, &mut line, b':').unwrap();
        assert_eq!(line, b"a");
        assert!(getline_bytes(&mut stream, &mut line, b':').is_err());
    }

    #[test]
    fn float_formatting_matches_cpp_default() {
        // Expected strings come from a C++ `std::ostringstream << value`.
        assert_eq!(format_general(1.0, 6), "1");
        assert_eq!(format_general(0.1 + 0.2, 6), "0.3");
        assert_eq!(format_general(1.0 / 3.0, 6), "0.333333");
        assert_eq!(format_general(1e20, 6), "1e+20");
        assert_eq!(format_general(1e-5, 6), "1e-05");
        assert_eq!(format_general(123456789.0, 6), "1.23457e+08");
        assert_eq!(format_general(0.000123456789, 6), "0.000123457");
        assert_eq!(format_general(100.0, 6), "100");
        assert_eq!(format_general(0.0001, 6), "0.0001");
        assert_eq!(format_general(-0.5, 6), "-0.5");
        assert_eq!(format_general(-0.0, 6), "-0");
        assert_eq!(format_general(999999.0, 6), "999999");
        assert_eq!(format_general(9999999.0, 6), "1e+07");
    }

    #[test]
    fn float_write_methods_use_cpp_formatting() {
        let mut out = Vec::new();
        write_f64(&mut out, 1.0 / 3.0).unwrap();
        write_byte(&mut out, b' ').unwrap();
        write_f32(&mut out, 0.5).unwrap();
        assert_eq!(out, b"0.333333 0.5");
    }
}
