//! EXIF GPS 使用度、分、秒三个无符号有理数，符号只能来自半球标志。
//! 将无效字段当作缺失，不能让 0/0、空字段或未知半球落到地图上的零点。
use exif::{Exif, In, Tag, Value};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Location {
    pub lat: f64,
    pub lon: f64,
    pub altitude: Option<f64>,
    pub direction: Option<(f64, bool)>,
    pub datum: Option<String>,
}

fn ascii(v: &Value) -> Option<&str> {
    let Value::Ascii(values) = v else { return None };
    let [s] = values.as_slice() else { return None };
    std::str::from_utf8(s)
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128)
}
fn number(r: &exif::Rational) -> Option<f64> {
    (r.denom != 0).then(|| r.to_f64())
}
fn single(v: &Value) -> Option<f64> {
    let Value::Rational(values) = v else {
        return None;
    };
    let [r] = values.as_slice() else { return None };
    number(r)
}
fn axis(v: &Value, reference: &Value, lat: bool) -> Option<f64> {
    let sign = match (lat, ascii(reference)?) {
        (true, "N") | (false, "E") => 1.,
        (true, "S") | (false, "W") => -1.,
        _ => return None,
    };
    let Value::Rational(a) = v else { return None };
    let [d, m, s] = a.as_slice() else { return None };
    let (d, m, s) = (number(d)?, number(m)?, number(s)?);
    let result = d + m / 60. + s / 3600.;
    (m < 60. && s < 60. && result <= if lat { 90. } else { 180. }).then_some(sign * result)
}
impl Location {
    pub fn read(exif: &Exif) -> Option<Self> {
        Self::parse(|tag| Some(&exif.get_field(tag, In::PRIMARY)?.value))
    }
    fn parse<'a>(get: impl Fn(Tag) -> Option<&'a Value>) -> Option<Self> {
        let altitude = (|| {
            let sign = match get(Tag::GPSAltitudeRef)? {
                Value::Byte(v) if v == &[0] => 1.,
                Value::Byte(v) if v == &[1] => -1.,
                _ => return None,
            };
            Some(sign * single(get(Tag::GPSAltitude)?)?)
        })();
        let direction = (|| {
            let magnetic = match ascii(get(Tag::GPSImgDirectionRef)?)? {
                "T" => false,
                "M" => true,
                _ => return None,
            };
            let degrees = single(get(Tag::GPSImgDirection)?)?;
            (degrees < 360.).then_some((degrees, magnetic))
        })();
        Some(Self {
            lat: axis(get(Tag::GPSLatitude)?, get(Tag::GPSLatitudeRef)?, true)?,
            lon: axis(get(Tag::GPSLongitude)?, get(Tag::GPSLongitudeRef)?, false)?,
            altitude,
            direction,
            datum: get(Tag::GPSMapDatum).and_then(ascii).map(str::to_owned),
        })
    }
}

#[test]
fn hemisphere_zero_and_invalid_gps() {
    use std::collections::HashMap;
    let rational =
        |a: &[(u32, u32)]| Value::Rational(a.iter().copied().map(exif::Rational::from).collect());
    let text = |s: &str| Value::Ascii(vec![s.as_bytes().to_vec()]);
    let mut fields = HashMap::from([
        (Tag::GPSLatitude, rational(&[(22, 1), (30, 1), (0, 1)])),
        (Tag::GPSLatitudeRef, text("S")),
        (Tag::GPSLongitude, rational(&[(110, 1), (0, 1), (36, 1)])),
        (Tag::GPSLongitudeRef, text("W")),
        (Tag::GPSAltitude, rational(&[(9, 2)])),
        (Tag::GPSAltitudeRef, Value::Byte(vec![1])),
        (Tag::GPSImgDirection, rational(&[(3599, 10)])),
        (Tag::GPSImgDirectionRef, text("M")),
        (Tag::GPSMapDatum, text("WGS-84")),
    ]);
    let read = |fields: &HashMap<_, _>| Location::parse(|tag| fields.get(&tag));
    let v = read(&fields).unwrap();
    assert_eq!(
        (v.lat, v.lon, v.altitude, v.direction),
        (-22.5, -110.01, Some(-4.5), Some((359.9, true)))
    );
    assert_eq!(v.datum.as_deref(), Some("WGS-84"));
    fields.insert(Tag::GPSLatitudeRef, text("N"));
    fields.insert(Tag::GPSLongitudeRef, text("E"));
    fields.insert(Tag::GPSImgDirection, rational(&[(360, 1)]));
    fields.insert(Tag::GPSLatitude, rational(&[(0, 1); 3]));
    let v = read(&fields).unwrap();
    assert_eq!((v.lat, v.lon, v.direction), (0., 110.01, None));
    for bad in [
        [(0, 0), (1, 1), (1, 1)],
        [(90, 1), (0, 1), (1, 100)],
        [(0, 1), (60, 1), (0, 1)],
    ] {
        fields.insert(Tag::GPSLatitude, rational(&bad));
        assert!(read(&fields).is_none());
    }
    fields.insert(Tag::GPSLatitude, rational(&[(0, 1); 3]));
    fields.insert(Tag::GPSLongitudeRef, text("N"));
    assert!(read(&fields).is_none());
}
