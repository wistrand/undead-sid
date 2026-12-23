//! The files of the .sidpatch version 1 draft in docs/, read with the crate's own JSON
//! reader: the schema, the pitch numbers, and the example in the spec.

use sid_player::json::{self, Value};

fn doc(name: &str) -> String {
    let path = format!("{}/../../docs/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn the_schema_is_read_and_written_back() {
    let text = doc("sidpatch-1.schema.json");
    let schema = json::parse(&text).expect("the schema is JSON");
    assert_eq!(schema.get("properties").and_then(|p| p.get("sidpatch")).and_then(|s| s.get("const")).and_then(Value::as_i64), Some(1));
    let patch = schema.get("$defs").and_then(|d| d.get("patch")).expect("a patch is defined");
    let required: Vec<&str> = patch.get("required").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(required, ["id", "name", "envelope", "wave"]);
    assert_eq!(json::parse(&schema.to_string()).unwrap(), schema);
}

// The pitch numbers are generated, not typed: each is the nearest integer to the value
// the spec names. None is near enough to a half for the host's pow to decide a rounding
// differently.
#[test]
fn the_pitch_numbers_are_the_ones_the_spec_names() {
    let tables = json::parse(&doc("sidpatch-1.tables.json")).expect("the tables are JSON");
    let cents: Vec<i64> = tables.get("cents").and_then(Value::as_array).unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
    assert_eq!(cents.len(), 1200);
    for (r, &value) in cents.iter().enumerate() {
        let exact = 2f64.powf(r as f64 / 1200.0) * 16_777_216.0;
        assert!((exact - exact.round()).abs() < 0.4999, "cents[{r}] is too near a half to generate");
        assert_eq!(value, exact.round() as i64, "cents[{r}]");
    }
    let note0 = 440.0 * 2f64.powf(-69.0 / 12.0);
    for (clock, hz) in [("pal", sid_core::PAL_CLOCK_HZ), ("ntsc", sid_core::NTSC_CLOCK_HZ)] {
        let exact = note0 * 16_777_216.0 / hz as f64 * 65_536.0;
        assert_eq!(tables.get("base").and_then(|b| b.get(clock)).and_then(Value::as_i64), Some(exact.round() as i64), "base.{clock}");
    }
}

#[test]
fn the_example_in_the_spec_is_json() {
    let spec = doc("sidpatch.md");
    let fence = "```";
    let from = spec.find(&format!("{fence}json\n")).expect("the spec has an example") + 8;
    let to = from + spec[from..].find(fence).unwrap();
    let bank = json::parse(&spec[from..to]).expect("the example is JSON");
    assert_eq!(bank.get("sidpatch").and_then(Value::as_i64), Some(1));
    let patches = bank.get("patches").and_then(Value::as_array).unwrap();
    let ids: Vec<&str> = patches.iter().filter_map(|p| p.get("id").and_then(Value::as_str)).collect();
    assert_eq!(ids, ["1", "2"]);
}
