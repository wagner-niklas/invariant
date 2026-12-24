//! Arrow values as PostgreSQL writes them, as text and in binary.

use anyhow::{Result, anyhow, bail};
use datafusion::arrow::array::*;
use datafusion::arrow::compute::cast;
use datafusion::arrow::datatypes::*;
use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};
use pgwire::api::Type;
use pgwire::api::results::{FieldFormat, FieldInfo};
use pgwire::messages::data::DataRow;

/// Days and microseconds from 1970 to 2000, where PostgreSQL starts to count.
const DAYS: i32 = 10_957;
const MICROS: i64 = DAYS as i64 * 86_400_000_000;

/// The type a client is told, and its modifier. `catalog`: the tables that describe the others
/// number things with `oid`.
pub fn pg_type(t: &DataType, catalog: bool) -> (Type, i32) {
    use DataType::*;
    match t {
        Boolean => (Type::BOOL, -1),
        Int8 | Int16 | UInt8 => (Type::INT2, -1),
        Int32 | UInt16 => (Type::INT4, -1),
        UInt32 if catalog => (Type::OID, -1),
        Int64 | UInt32 => (Type::INT8, -1),
        UInt64 => (Type::NUMERIC, -1),
        Decimal32(p, s) | Decimal64(p, s) | Decimal128(p, s) | Decimal256(p, s) => (Type::NUMERIC, if *s < 0 { -1 } else { ((*p as i32) << 16 | *s as i32) + 4 }),
        Float16 | Float32 => (Type::FLOAT4, -1),
        Float64 => (Type::FLOAT8, -1),
        Date32 | Date64 => (Type::DATE, -1),
        Time32(_) | Time64(_) => (Type::TIME, -1),
        Timestamp(_, None) => (Type::TIMESTAMP, -1),
        Timestamp(_, Some(_)) => (Type::TIMESTAMPTZ, -1),
        Binary | LargeBinary | BinaryView | FixedSizeBinary(_) => (Type::BYTEA, -1),
        Dictionary(_, v) => pg_type(v, catalog),
        List(f) | LargeList(f) if catalog => match f.data_type() {
            Int16 => (Type::INT2_ARRAY, -1),
            _ => (Type::TEXT_ARRAY, -1),
        },
        _ => (Type::TEXT, -1),
    }
}

/// The bytes a type always has, or -1.
pub fn width(t: &Type) -> i16 {
    match *t {
        Type::BOOL | Type::CHAR => 1,
        Type::INT2 => 2,
        Type::INT4 | Type::FLOAT4 | Type::DATE | Type::OID => 4,
        Type::INT8 | Type::FLOAT8 | Type::TIME | Type::TIMESTAMP | Type::TIMESTAMPTZ => 8,
        _ => -1,
    }
}

pub fn fields(schema: &Schema, catalog: bool, format: impl Fn(usize) -> FieldFormat) -> Vec<FieldInfo> {
    schema
        .fields()
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let (t, modifier) = pg_type(f.data_type(), catalog);
            // An array is only written as text.
            let format = if matches!(t, Type::INT2_ARRAY | Type::TEXT_ARRAY) { FieldFormat::Text } else { format(i) };
            FieldInfo::new(f.name().clone(), None, None, t.clone(), format).with_type_size(width(&t)).with_type_modifier(modifier)
        })
        .collect()
}

/// One column brought to the Arrow type that is written for its PostgreSQL type.
enum Column {
    Bool(BooleanArray),
    Int(Int64Array, i16),
    Float(Float64Array),
    Single(Float32Array),
    Date(Date32Array),
    Time(Time64MicrosecondArray),
    Stamp(TimestampMicrosecondArray, bool),
    Bytes(BinaryArray),
    Number(StringArray),
    Text(StringArray),
}

fn column(a: &ArrayRef, t: &Type) -> Result<Column> {
    fn as_<T: Clone + 'static>(a: &ArrayRef, t: DataType) -> Result<T> {
        let a = cast(a, &t)?;
        a.as_any().downcast_ref::<T>().cloned().ok_or_else(|| anyhow!("a value could not be written"))
    }
    Ok(match *t {
        Type::BOOL => Column::Bool(as_(a, DataType::Boolean)?),
        Type::INT2 | Type::INT4 | Type::INT8 | Type::OID => Column::Int(as_(a, DataType::Int64)?, width(t)),
        Type::FLOAT8 => Column::Float(as_(a, DataType::Float64)?),
        Type::FLOAT4 => Column::Single(as_(a, DataType::Float32)?),
        Type::DATE => Column::Date(as_(a, DataType::Date32)?),
        Type::TIME => Column::Time(as_(a, DataType::Time64(TimeUnit::Microsecond))?),
        Type::TIMESTAMP => Column::Stamp(as_(a, DataType::Timestamp(TimeUnit::Microsecond, None))?, false),
        Type::TIMESTAMPTZ => Column::Stamp(as_(a, DataType::Timestamp(TimeUnit::Microsecond, Some("+00:00".into())))?, true),
        Type::BYTEA => Column::Bytes(as_(a, DataType::Binary)?),
        Type::NUMERIC => Column::Number(as_(a, DataType::Utf8)?),
        Type::INT2_ARRAY | Type::TEXT_ARRAY => Column::Text(lists(a)?),
        _ if a.data_type().is_nested() => {
            let options = FormatOptions::default();
            let f = ArrayFormatter::try_new(a, &options)?;
            Column::Text((0..a.len()).map(|i| a.is_valid(i).then(|| f.value(i).to_string())).collect())
        }
        _ => Column::Text(as_(a, DataType::Utf8)?),
    })
}

/// `{1,2}`, for the few arrays of names and numbers in the catalog.
fn lists(a: &ArrayRef) -> Result<StringArray> {
    let l = cast(a, &DataType::new_list(DataType::Utf8, true))?;
    let l = l.as_list::<i32>();
    Ok((0..l.len())
        .map(|i| {
            l.is_valid(i).then(|| {
                let v = l.value(i);
                let v = v.as_string::<i32>();
                format!("{{{}}}", v.iter().map(|x| x.unwrap_or("NULL")).collect::<Vec<_>>().join(","))
            })
        })
        .collect())
}

/// The rows of a batch, for columns that were announced as `to`.
pub fn rows(b: &RecordBatch, to: &[FieldInfo]) -> Result<Vec<DataRow>> {
    if b.num_columns() != to.len() {
        bail!("the columns of this table have changed. Connect again");
    }
    let columns = b.columns().iter().zip(to).map(|(a, f)| Ok((column(a, f.datatype())?, f.format()))).collect::<Result<Vec<_>>>()?;
    let mut value = Vec::new();
    (0..b.num_rows())
        .map(|i| {
            let mut row = Vec::with_capacity(columns.len() * 12);
            for (c, format) in &columns {
                value.clear();
                if write(c, i, *format == FieldFormat::Binary, &mut value)? {
                    row.extend((value.len() as i32).to_be_bytes());
                    row.extend(&value);
                } else {
                    row.extend((-1i32).to_be_bytes());
                }
            }
            Ok(DataRow::new(row.as_slice().into(), columns.len() as i16))
        })
        .collect()
}

/// Writes one value; `false` for a missing one.
fn write(c: &Column, i: usize, binary: bool, out: &mut Vec<u8>) -> Result<bool> {
    macro_rules! value {
        ($a:expr) => {{
            if $a.is_null(i) {
                return Ok(false);
            }
            $a.value(i)
        }};
    }
    match c {
        Column::Bool(a) => {
            let v = value!(a);
            out.push(if binary {
                v as u8
            } else if v {
                b't'
            } else {
                b'f'
            })
        }
        Column::Int(a, width) => {
            let v = value!(a);
            // The last bytes are the number in fewer of them; the type says that it fits.
            if binary { out.extend(&v.to_be_bytes()[8 - *width as usize..]) } else { out.extend(v.to_string().bytes()) }
        }
        Column::Float(a) => {
            let v = value!(a);
            if binary { out.extend(v.to_be_bytes()) } else { out.extend(float(v.is_infinite(), v < 0.0, v.to_string()).bytes()) }
        }
        Column::Single(a) => {
            let v = value!(a);
            if binary { out.extend(v.to_be_bytes()) } else { out.extend(float(v.is_infinite(), v < 0.0, v.to_string()).bytes()) }
        }
        Column::Date(a) => {
            let v = value!(a);
            if binary {
                out.extend(v.checked_sub(DAYS).ok_or_else(|| anyhow!("a date is out of range"))?.to_be_bytes());
            } else {
                out.extend(day(v)?.bytes());
            }
        }
        Column::Time(a) => {
            let v = value!(a);
            if binary { out.extend(v.to_be_bytes()) } else { out.extend(clock(v).bytes()) }
        }
        Column::Stamp(a, zone) => {
            let v = value!(a);
            if binary {
                out.extend(v.checked_sub(MICROS).ok_or_else(|| anyhow!("a time is out of range"))?.to_be_bytes());
            } else {
                let days = i32::try_from(v.div_euclid(86_400_000_000))?;
                out.extend(format!("{} {}{}", day(days)?, clock(v.rem_euclid(86_400_000_000)), if *zone { "+00" } else { "" }).bytes());
            }
        }
        Column::Bytes(a) => {
            let v = value!(a);
            if binary { out.extend(v) } else { out.extend(format!("\\x{}", hex::encode(v)).bytes()) }
        }
        Column::Number(a) => {
            let v = value!(a);
            if binary { number(v, out)? } else { out.extend(v.bytes()) }
        }
        Column::Text(a) => out.extend(value!(a).bytes()),
    }
    Ok(true)
}

fn float(infinite: bool, negative: bool, plain: String) -> String {
    match (infinite, negative) {
        (true, true) => "-Infinity".into(),
        (true, false) => "Infinity".into(),
        _ => plain,
    }
}

fn day(days: i32) -> Result<String> {
    use chrono::Datelike;
    let d = chrono::NaiveDate::from_num_days_from_ce_opt(days.checked_add(719_163).ok_or_else(|| anyhow!("a date is out of range"))?).ok_or_else(|| anyhow!("a date is out of range"))?;
    Ok(if d.year() > 0 { format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()) } else { format!("{:04}-{:02}-{:02} BC", 1 - d.year(), d.month(), d.day()) })
}

fn clock(micros: i64) -> String {
    let (s, rest) = (micros / 1_000_000, micros % 1_000_000);
    let plain = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    if rest == 0 { plain } else { format!("{plain}.{}", format!("{rest:06}").trim_end_matches('0')) }
}

/// `numeric` in binary: groups of four digits, the place of the first, the sign, the digits after
/// the point.
fn number(text: &str, out: &mut Vec<u8>) -> Result<()> {
    let (negative, digits) = text.strip_prefix('-').map_or((false, text), |d| (true, d));
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    if !whole.bytes().chain(part.bytes()).all(|b| b.is_ascii_digit()) {
        bail!("{text} is not a number");
    }
    let all = format!("{}{whole}{part}{}", "0".repeat((4 - whole.len() % 4) % 4), "0".repeat((4 - part.len() % 4) % 4));
    let mut groups: Vec<i16> = all.as_bytes().chunks(4).map(|c| c.iter().fold(0, |n, b| n * 10 + (b - b'0') as i16)).collect();
    let mut first = whole.len().div_ceil(4) as i16 - 1;
    while groups.last() == Some(&0) {
        groups.pop();
    }
    let zeros = groups.iter().take_while(|g| **g == 0).count();
    groups.drain(..zeros);
    first -= zeros as i16;
    if groups.is_empty() {
        first = 0
    }
    out.extend((groups.len() as i16).to_be_bytes());
    out.extend(first.to_be_bytes());
    out.extend((if negative && !groups.is_empty() { 0x4000i16 } else { 0 }).to_be_bytes());
    out.extend((part.len() as i16).to_be_bytes());
    groups.iter().for_each(|g| out.extend(g.to_be_bytes()));
    Ok(())
}

/// A parameter as it stands in SQL. Nothing of it can become more than one value.
pub fn literal(bytes: Option<&[u8]>, t: &Type, binary: bool) -> Result<String> {
    let Some(b) = bytes else { return Ok("NULL".into()) };
    let short = || anyhow!("a parameter of the type {} cannot be read", t.name());
    fn be<const N: usize>(b: &[u8]) -> Option<[u8; N]> {
        b.try_into().ok()
    }
    let text = if !binary {
        std::str::from_utf8(b)?.to_string()
    } else {
        match *t {
            Type::BOOL => (b.first().ok_or_else(short)? != &0).to_string(),
            Type::INT2 => i16::from_be_bytes(be(b).ok_or_else(short)?).to_string(),
            Type::INT4 => i32::from_be_bytes(be(b).ok_or_else(short)?).to_string(),
            Type::OID => u32::from_be_bytes(be(b).ok_or_else(short)?).to_string(),
            Type::INT8 => i64::from_be_bytes(be(b).ok_or_else(short)?).to_string(),
            Type::FLOAT4 => f32::from_be_bytes(be(b).ok_or_else(short)?).to_string(),
            Type::FLOAT8 => f64::from_be_bytes(be(b).ok_or_else(short)?).to_string(),
            Type::DATE => day(i32::from_be_bytes(be(b).ok_or_else(short)?).checked_add(DAYS).ok_or_else(short)?)?,
            Type::TIMESTAMP | Type::TIMESTAMPTZ => {
                let v = i64::from_be_bytes(be(b).ok_or_else(short)?).checked_add(MICROS).ok_or_else(short)?;
                format!("{} {}", day(i32::try_from(v.div_euclid(86_400_000_000))?)?, clock(v.rem_euclid(86_400_000_000)))
            }
            Type::NUMERIC => read_number(b).ok_or_else(short)?,
            Type::UUID => uuid::Uuid::from_slice(b)?.to_string(),
            Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN | Type::JSON => std::str::from_utf8(b)?.to_string(),
            _ => bail!("parameters of the type {} are not supported. Send it as text", t.name()),
        }
    };
    let quoted = format!("'{}'", text.replace('\'', "''"));
    Ok(match *t {
        Type::BOOL => matches!(text.to_ascii_lowercase().as_str(), "t" | "true" | "1" | "on" | "yes").to_string(),
        Type::INT2 | Type::INT4 | Type::INT8 | Type::OID => text.trim().parse::<i64>().map_err(|_| short())?.to_string(),
        Type::FLOAT4 | Type::FLOAT8 => format!("CAST({quoted} AS DOUBLE)"),
        Type::NUMERIC => {
            // As many places as it has: a fixed scale would round it.
            let scale = text.split_once('.').map_or(0, |(_, p)| p.len()).min(30);
            format!("CAST({quoted} AS DECIMAL(38, {scale}))")
        }
        Type::DATE => format!("CAST({quoted} AS DATE)"),
        Type::TIMESTAMP => format!("CAST({quoted} AS TIMESTAMP)"),
        Type::TIMESTAMPTZ => format!("CAST({quoted} AS TIMESTAMPTZ)"),
        _ => quoted,
    })
}

fn read_number(b: &[u8]) -> Option<String> {
    let n: Vec<i16> = b.as_chunks::<2>().0.iter().map(|c| i16::from_be_bytes([c[0], c[1]])).collect();
    let [count, first, sign, scale, groups @ ..] = n.as_slice() else { return None };
    if groups.len() != *count as usize || !matches!(*sign, 0 | 0x4000) || *scale < 0 || first.unsigned_abs() > 100 {
        return None;
    }
    let at = |place: i32| usize::try_from(*first as i32 - place).ok().and_then(|i| groups.get(i)).copied().unwrap_or(0);
    let whole: String = (0..=(*first).max(0) as i32).rev().map(|p| format!("{:04}", at(p))).collect();
    let part: String = (1..=(*scale as i32 + 3) / 4).map(|p| format!("{:04}", at(-p))).collect();
    let whole = whole.trim_start_matches('0');
    Some(format!("{}{}{}{}", if *sign == 0 { "" } else { "-" }, if whole.is_empty() { "0" } else { whole }, if *scale > 0 { "." } else { "" }, &part[..*scale as usize]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_keep_every_digit_in_binary() {
        for t in ["0", "1", "-1", "10000", "123456789.0001", "-0.05", "0.00001200", "99999999999999999999999999999999999999", "20000000", "0.10"] {
            let mut b = vec![];
            number(t, &mut b).unwrap();
            assert_eq!(read_number(&b).as_deref(), Some(t));
        }
    }

    #[test]
    fn a_parameter_stays_one_value() {
        assert_eq!(literal(Some(b"x'; DROP TABLE t --"), &Type::TEXT, false).unwrap(), "'x''; DROP TABLE t --'");
        assert!(literal(Some(b"1 OR 1=1"), &Type::INT4, false).is_err());
        assert_eq!(literal(Some(b"1); --"), &Type::NUMERIC, false).unwrap(), "CAST('1); --' AS DECIMAL(38, 0))");
        assert_eq!(literal(None, &Type::INT4, true).unwrap(), "NULL");
    }

    #[test]
    fn dates_and_times_are_written_like_postgresql() {
        assert_eq!((day(0).unwrap(), day(-719_163).unwrap()), ("1970-01-01".into(), "0001-12-31 BC".into()));
        assert_eq!((clock(3_600_000_000), clock(1_500)), ("01:00:00".into(), "00:00:00.0015".into()));
        assert_eq!(literal(Some(&0i32.to_be_bytes()), &Type::DATE, true).unwrap(), "CAST('2000-01-01' AS DATE)");
    }
}
