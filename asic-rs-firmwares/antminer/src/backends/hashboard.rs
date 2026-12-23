use std::collections::BTreeSet;

use measurements::Temperature;
use serde_json::{Map, Value};

pub(super) fn reported_positions(stats: &Map<String, Value>) -> BTreeSet<u8> {
    stats
        .iter()
        .filter_map(|(key, value)| {
            let suffix = if let Some(suffix) = key.strip_prefix("chain_rate") {
                // Fixed unused slots have an empty rate; zero still reports a board.
                let reported =
                    value.is_number() || value.as_str().is_some_and(|rate| !rate.trim().is_empty());
                reported.then_some(suffix)
            } else if let Some(suffix) = key.strip_prefix("chain_acn") {
                value.as_u64().filter(|chips| *chips > 0).map(|_| suffix)
            } else {
                [
                    "temp_chip",
                    "temp_pcb",
                    "temp_in_chip_",
                    "temp_out_chip_",
                    "temp2_",
                ]
                .into_iter()
                .find_map(|prefix| key.strip_prefix(prefix))
                .filter(|_| temperature_range(value).is_some())
            }?;
            if suffix.starts_with('0') || !suffix.bytes().all(|digit| digit.is_ascii_digit()) {
                return None;
            }
            let position = suffix.parse::<u16>().ok()?.checked_sub(1)?;
            u8::try_from(position).ok()
        })
        .collect()
}

pub(super) fn chip_temperatures(
    stats: &Map<String, Value>,
    index: u16,
) -> (Option<Temperature>, Option<Temperature>) {
    let range = stats
        .get(&format!("temp_chip{index}"))
        .and_then(temperature_range);
    let inlet = stats
        .get(&format!("temp_in_chip_{index}"))
        .and_then(positive_number)
        .or_else(|| range.map(|(coolest, _)| coolest));
    let outlet = stats
        .get(&format!("temp_out_chip_{index}"))
        .and_then(positive_number)
        .or_else(|| range.map(|(_, hottest)| hottest))
        .or_else(|| {
            stats
                .get(&format!("temp2_{index}"))
                .and_then(positive_number)
        });
    (
        inlet.map(Temperature::from_celsius),
        outlet.map(Temperature::from_celsius),
    )
}

fn positive_number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn temperature_range(value: &Value) -> Option<(f64, f64)> {
    if let Some(number) = positive_number(value) {
        return Some((number, number));
    }
    let text = value.as_str()?.trim();
    // The wire uses hyphens as separators, not signed sensor readings.
    if text.starts_with('-') || text.contains("--") {
        return None;
    }
    text.split('-')
        .filter_map(|part| part.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .fold(None, |range, value| {
            Some(match range {
                None => (value, value),
                Some((min, max)) => (value.min(min), value.max(max)),
            })
        })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use asic_rs_core::{data::collector::DataField, traits::miner::GetHashboards};
    use asic_rs_makes_antminer::models::AntMinerModel;
    use serde_json::{Value, json};

    use crate::{
        backends::{v2020::AntMinerV2020, v2023_07::AntMinerV202307},
        test::json::{
            v2020::AM_STATS,
            v2023_07::{L9_STATS, L11_STATS},
        },
    };

    fn miners() -> [Box<dyn GetHashboards>; 2] {
        [
            Box::new(AntMinerV2020::new(
                [127, 0, 0, 1].into(),
                AntMinerModel::S19Pro,
            )),
            Box::new(AntMinerV202307::new(
                [127, 0, 0, 1].into(),
                AntMinerModel::S19Pro,
            )),
        ]
    }

    fn stats(fixture: &str) -> Value {
        serde_json::from_str::<Value>(fixture).expect("recorded stats")["STATS"][1].clone()
    }

    #[test]
    fn recorded_legacy_and_split_chip_readings_reach_both_backends() {
        for miner in miners() {
            for (fixture, inlet, outlet) in [
                (AM_STATS, 50.0, 78.0),
                (L9_STATS, 59.0, 64.0),
                (L11_STATS, 53.0, 55.0),
            ] {
                let boards = miner
                    .parse_hashboards(&HashMap::from([(DataField::Hashboards, stats(fixture))]));
                assert_eq!(
                    boards
                        .iter()
                        .map(|board| board.position)
                        .collect::<Vec<_>>(),
                    [0, 1, 2]
                );
                assert_eq!(
                    boards[0].inlet_chip_temperature.unwrap().as_celsius(),
                    inlet
                );
                assert_eq!(
                    boards[0].outlet_chip_temperature.unwrap().as_celsius(),
                    outlet
                );
                assert_eq!(boards[0].expected_chips, Some(114));
            }
        }
    }

    #[test]
    fn removed_and_added_boards_keep_their_positions_and_expected_capacity() {
        for miner in miners() {
            let mut observed = stats(AM_STATS);
            let fields = observed.as_object_mut().unwrap();
            fields.retain(|key, _| {
                !(key.ends_with('2')
                    && ["chain_", "temp", "freq"]
                        .iter()
                        .any(|prefix| key.starts_with(prefix)))
            });
            fields.insert("miner_count".into(), json!(2));
            let sparse =
                miner.parse_hashboards(&HashMap::from([(DataField::Hashboards, observed.clone())]));
            assert_eq!(
                sparse
                    .iter()
                    .map(|board| board.position)
                    .collect::<Vec<_>>(),
                [0, 2]
            );
            assert_eq!(sparse[1].working_chips, Some(114));
            assert_eq!(
                sparse[1].outlet_chip_temperature.unwrap().as_celsius(),
                69.0
            );
            observed["chain_rate4"] = json!(0);
            observed["chain_acn4"] = json!(0);
            let expanded =
                miner.parse_hashboards(&HashMap::from([(DataField::Hashboards, observed)]));
            assert_eq!(
                expanded
                    .iter()
                    .map(|board| board.position)
                    .collect::<Vec<_>>(),
                [0, 2, 3]
            );
            assert_eq!(expanded[2].expected_chips, None);
            assert_eq!(expanded[2].active, Some(false));
            assert_eq!(expanded[2].hashrate.as_ref().unwrap().value, 0.0);
        }
    }

    #[test]
    fn absent_or_malformed_responses_do_not_manufacture_model_boards() {
        for miner in miners() {
            assert!(miner.parse_hashboards(&HashMap::new()).is_empty());
            for value in [
                Value::Null,
                json!([]),
                json!({}),
                json!({"miner_count": 3, "chain_rate4": "", "chain_acn4": 0, "temp_chip4": "0-0-0-0"}),
            ] {
                assert!(
                    miner
                        .parse_hashboards(&HashMap::from([(DataField::Hashboards, value)]))
                        .is_empty()
                );
            }
            let invalid = json!({"chain_rate0": 1, "chain_rate+1": 1, "chain_rate01": 1, "chain_rate257": 1, "chain_rate999999": 1, "chain_rate256": 0});
            let boards = miner.parse_hashboards(&HashMap::from([(DataField::Hashboards, invalid)]));
            assert_eq!(boards.len(), 1);
            assert_eq!(boards[0].position, u8::MAX);
            assert_eq!(boards[0].expected_chips, None);
        }
    }

    #[test]
    fn chip_sentinels_are_ignored_and_explicit_readings_take_precedence() {
        for miner in miners() {
            let mut data = json!({"chain_rate1": 0, "temp_chip1": "0-50-NaN-78", "temp_in_chip_1": "51", "temp_out_chip_1": 80});
            let boards =
                miner.parse_hashboards(&HashMap::from([(DataField::Hashboards, data.clone())]));
            assert_eq!(boards[0].inlet_chip_temperature.unwrap().as_celsius(), 51.0);
            assert_eq!(
                boards[0].outlet_chip_temperature.unwrap().as_celsius(),
                80.0
            );
            data["temp_in_chip_1"] = json!("NaN");
            data["temp_out_chip_1"] = json!(-1);
            let boards =
                miner.parse_hashboards(&HashMap::from([(DataField::Hashboards, data.clone())]));
            assert_eq!(boards[0].inlet_chip_temperature.unwrap().as_celsius(), 50.0);
            assert_eq!(
                boards[0].outlet_chip_temperature.unwrap().as_celsius(),
                78.0
            );
            for invalid in ["0-0-0-0", "NaN-inf", "-10", "50--10"] {
                data["temp_chip1"] = json!(invalid);
                let boards =
                    miner.parse_hashboards(&HashMap::from([(DataField::Hashboards, data.clone())]));
                assert!(boards[0].inlet_chip_temperature.is_none());
                assert!(boards[0].outlet_chip_temperature.is_none());
            }
            data["temp2_1"] = json!(72);
            let boards = miner.parse_hashboards(&HashMap::from([(DataField::Hashboards, data)]));
            assert_eq!(
                boards[0].outlet_chip_temperature.unwrap().as_celsius(),
                72.0
            );
        }
    }
}
