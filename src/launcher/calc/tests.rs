use super::*;

#[test]
fn evaluates_basic_and_explicit_arithmetic() {
    let (excl, res) = evaluate_query("= 1920*9/16");
    assert!(excl);
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].name_orig, "1080");
    assert_eq!(res[0].kind, ItemKind::Calculator);

    let (excl2, res2) = evaluate_query("(2 + 3) * 4 - 1.5");
    assert!(!excl2);
    assert_eq!(res2[0].name_orig, "18.5");

    let (_, res3) = evaluate_query("0.1 + 0.2");
    assert_eq!(res3[0].name_orig, "0.3");
}

#[test]
fn evaluates_hex_binary_and_base_conversions() {
    let (excl, res) = evaluate_query("0xFF");
    assert!(!excl);
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].name_orig, "255");
    assert!(res[0].subtitle.contains("0xFF"));

    let (_, res_bin) = evaluate_query("0b101010");
    assert_eq!(res_bin[0].name_orig, "42");

    let (_, res_hex) = evaluate_query("255 to hex");
    assert_eq!(res_hex[0].name_orig, "0xFF");
}

#[test]
fn evaluates_percentages() {
    let (_, r1) = evaluate_query("200 + 15%");
    assert_eq!(r1[0].name_orig, "230");

    let (_, r2) = evaluate_query("200 - 15%");
    assert_eq!(r2[0].name_orig, "170");

    let (_, r3) = evaluate_query("15% of 200");
    assert_eq!(r3[0].name_orig, "30");

    let (_, r4) = evaluate_query("25% от 400");
    assert_eq!(r4[0].name_orig, "100");
}

#[test]
fn evaluates_hex_and_rgb_colors() {
    let (excl, res) = evaluate_query("#1e1e1e");
    assert!(!excl);
    assert_eq!(res.len(), 2);
    assert_eq!(res[0].kind, ItemKind::Color);
    assert_eq!(res[0].name_orig, "rgb(30, 30, 30)");
    assert_eq!(res[0].color_swatch, Some(0x1E1E1E));
    assert!(res[0].subtitle.contains("#1E1E1E"));

    let (_, res_rgb) = evaluate_query("rgb(255, 0, 128)");
    assert_eq!(res_rgb[0].name_orig, "#FF0080");
    assert_eq!(res_rgb[0].color_swatch, Some(0xFF0080));
}

#[test]
fn evaluates_unit_conversions() {
    let (_, r1) = evaluate_query("10 km to mi");
    assert_eq!(r1.len(), 1);
    assert_eq!(r1[0].name_orig, "6.213712 mi");

    let (_, r2) = evaluate_query("5 кг в lb");
    assert_eq!(r2.len(), 1);
    assert!(r2[0].name_orig.starts_with("11.0231"));

    let (_, r3) = evaluate_query("2 l -> ml");
    assert_eq!(r3[0].name_orig, "2000 ml");

    let (_, r4) = evaluate_query("1 GiB to MiB");
    assert_eq!(r4[0].name_orig, "1024 MiB");

    let (_, r5) = evaluate_query("2.5 h in min");
    assert_eq!(r5[0].name_orig, "150 min");

    // Cross-category conversion must be ignored.
    assert!(evaluate_query("10 km to kg").1.is_empty());
}

#[test]
fn evaluates_timezone_conversions() {
    let (_, r1) = evaluate_query("14:30 msk to utc");
    assert_eq!(r1.len(), 1);
    assert_eq!(r1[0].name_orig, "11:30");

    let (_, r2) = evaluate_query("23:00 utc в msk");
    assert_eq!(r2.len(), 1);
    assert_eq!(r2[0].name_orig, "02:00 (+1 д)");

    let (_, r3) = evaluate_query("12:00 utc+3 to utc-5");
    assert_eq!(r3.len(), 1);
    assert_eq!(r3[0].name_orig, "04:00");
}

#[test]
fn ignores_non_math_queries_without_equals() {
    assert!(evaluate_query("notepad").1.is_empty());
    assert!(evaluate_query("2026").1.is_empty());
    assert!(evaluate_query("7-zip").1.is_empty());
    assert!(evaluate_query("pi").1.is_empty());
}

#[test]
fn evaluates_temperature_speed_css_hsl_and_dev_utilities() {
    // Temperature
    let (_, t1) = evaluate_query("25 c to f");
    assert_eq!(t1[0].name_orig, "77 °F");
    let (_, t2) = evaluate_query("300 k -> c");
    assert_eq!(t2[0].name_orig, "26.85 °C");
    let (_, t3) = evaluate_query("-40 f в c");
    assert_eq!(t3[0].name_orig, "-40 °C");

    // Speed & CSS (including disambiguated `pt` for CSS vs US pint)
    let (_, s1) = evaluate_query("36 kmh to m/s");
    assert_eq!(s1[0].name_orig, "10 m/s");
    let (_, c1) = evaluate_query("24 px to rem");
    assert_eq!(c1[0].name_orig, "1.5 rem");
    let (_, c2) = evaluate_query("12 pt to px");
    assert_eq!(c2[0].name_orig, "16 px");
    let (_, c3) = evaluate_query("16 px to pt");
    assert_eq!(c3[0].name_orig, "12 pt");
    let (_, v_pt) = evaluate_query("2 pt to ml");
    assert!(v_pt[0].name_orig.starts_with("946.35"));

    // HSL color input
    let (_, h1) = evaluate_query("hsl(0, 100%, 50%)");
    assert_eq!(h1.len(), 2);
    assert_eq!(h1[0].kind, ItemKind::Color);
    assert_eq!(h1[0].name_orig, "#FF0000");
    assert_eq!(h1[1].name_orig, "rgb(255, 0, 0)");

    // UUID v4
    let (_, u) = evaluate_query("uuid");
    assert_eq!(u.len(), 2);
    assert_eq!(u[0].name_orig.len(), 36);
    assert_eq!(u[0].name_orig.as_bytes()[14], b'4');

    // Timestamp
    let (_, ts) = evaluate_query("ts 0");
    assert_eq!(ts[0].name_orig, "1970-01-01 00:00:00 UTC");

    // Base64 & URL & Hashes
    let (_, b64) = evaluate_query("b64 hello");
    assert_eq!(b64[0].name_orig, "aGVsbG8=");
    let (_, b64d) = evaluate_query("b64d aGVsbG8=");
    assert_eq!(b64d[0].name_orig, "hello");
    let (_, ue) = evaluate_query("urlenc rust win32");
    assert_eq!(ue[0].name_orig, "rust%20win32");
    let (_, ud) = evaluate_query("urldec rust%20win32");
    assert_eq!(ud[0].name_orig, "rust win32");
    let (_, h256) = evaluate_query("sha256 abc");
    assert_eq!(
        h256[0].name_orig,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let (_, crc) = evaluate_query("crc32 123456789");
    assert_eq!(crc[0].name_orig, "CBF43926");
}
