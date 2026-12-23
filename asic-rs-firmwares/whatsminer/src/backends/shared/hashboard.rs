use std::collections::BTreeMap;

use serde_json::Value;

pub(in crate::backends) fn reported_boards<'a>(
    data: &'a Value,
    array: &str,
    position_keys: &[&str],
) -> BTreeMap<u8, &'a Value> {
    let Some(boards) = data.get(array).and_then(Value::as_array) else {
        return BTreeMap::new();
    };
    let mut reported = BTreeMap::new();
    for (index, board) in boards.iter().enumerate() {
        if !board.as_object().is_some_and(|fields| !fields.is_empty()) {
            continue;
        }
        let position = match position_keys.iter().find_map(|key| board.get(key)) {
            Some(position) => position
                .as_u64()
                .and_then(|position| u8::try_from(position).ok()),
            None => u8::try_from(index).ok(),
        };
        if let Some(position) = position {
            // A repeated ID must not create two observations of the same board.
            reported.entry(position).or_insert(board);
        }
    }
    reported
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use asic_rs_core::{data::collector::DataField, traits::miner::GetHashboards};
    use asic_rs_makes_whatsminer::models::WhatsMinerModel;
    use serde_json::{Value, json};

    use crate::{
        backends::{v2::WhatsMinerV2, v3::WhatsMinerV3},
        test::json::{
            v2::DEVS_COMMAND,
            v3::{GET_DEVICE_INFO_COMMAND, GET_MINER_STATUS_EDEVS_COMMAND},
        },
    };

    struct Fixture {
        miner: Box<dyn GetHashboards>,
        data: Value,
        array: &'static str,
        position: &'static str,
        rate: &'static str,
    }

    fn fixtures() -> [Fixture; 2] {
        let mut v3 =
            serde_json::from_str::<Value>(GET_DEVICE_INFO_COMMAND).unwrap()["msg"]["miner"].clone();
        v3["edevs"] = serde_json::from_str::<Value>(GET_MINER_STATUS_EDEVS_COMMAND).unwrap()["msg"]
            ["edevs"]
            .clone();
        [
            Fixture {
                miner: Box::new(WhatsMinerV2::new(
                    [127, 0, 0, 1].into(),
                    WhatsMinerModel::M60SVK40,
                )),
                data: serde_json::from_str(DEVS_COMMAND).unwrap(),
                array: "DEVS",
                position: "Slot",
                rate: "MHS av",
            },
            Fixture {
                miner: Box::new(WhatsMinerV3::new(
                    [127, 0, 0, 1].into(),
                    WhatsMinerModel::M60SVK40,
                )),
                data: v3,
                array: "edevs",
                position: "id",
                rate: "hash-average",
            },
        ]
    }

    #[test]
    fn recorded_sparse_and_reordered_boards_preserve_their_telemetry() {
        for mut fixture in fixtures() {
            let original = fixture.miner.parse_hashboards(&HashMap::from([(
                DataField::Hashboards,
                fixture.data.clone(),
            )]));
            assert_eq!(
                original
                    .iter()
                    .map(|board| board.position)
                    .collect::<Vec<_>>(),
                [0, 1, 2]
            );
            fixture.data[fixture.array] = json!([
                fixture.data[fixture.array][2],
                fixture.data[fixture.array][0]
            ]);
            let sparse = fixture.miner.parse_hashboards(&HashMap::from([(
                DataField::Hashboards,
                fixture.data.clone(),
            )]));
            assert_eq!(sparse, vec![original[0].clone(), original[2].clone()]);
            fixture.data[fixture.array][0][fixture.rate] = json!(0);
            let inactive = fixture.miner.parse_hashboards(&HashMap::from([(
                DataField::Hashboards,
                fixture.data.clone(),
            )]));
            assert_eq!(inactive[1].position, 2);
            assert_eq!(inactive[1].active, Some(false));
            assert_eq!(
                inactive[1].outlet_chip_temperature,
                original[2].outlet_chip_temperature
            );
            fixture.data[fixture.array][0][fixture.position] = json!(7);
            let expanded = fixture
                .miner
                .parse_hashboards(&HashMap::from([(DataField::Hashboards, fixture.data)]));
            assert_eq!(
                expanded
                    .iter()
                    .map(|board| board.position)
                    .collect::<Vec<_>>(),
                [0, 7]
            );
            assert_eq!(expanded[1].expected_chips, None);
        }
    }

    #[test]
    fn empty_and_malformed_arrays_do_not_create_expected_boards() {
        for mut fixture in fixtures() {
            assert!(fixture.miner.parse_hashboards(&HashMap::new()).is_empty());
            for invalid in [
                Value::Null,
                json!({}),
                json!(false),
                json!([]),
                json!([null, {}, false]),
            ] {
                fixture.data[fixture.array] = invalid;
                assert!(
                    fixture
                        .miner
                        .parse_hashboards(&HashMap::from([(
                            DataField::Hashboards,
                            fixture.data.clone()
                        )]))
                        .is_empty()
                );
            }
        }
    }

    #[test]
    fn positions_are_bounded_unique_and_only_missing_ids_use_array_order() {
        for mut fixture in fixtures() {
            let mut board = fixture.data[fixture.array][0].clone();
            for invalid in [
                json!(-1),
                json!(256),
                json!(u64::MAX),
                json!("wrong"),
                Value::Null,
            ] {
                board[fixture.position] = invalid;
                fixture.data[fixture.array] = json!([board]);
                assert!(
                    fixture
                        .miner
                        .parse_hashboards(&HashMap::from([(
                            DataField::Hashboards,
                            fixture.data.clone()
                        )]))
                        .is_empty()
                );
            }
            board[fixture.position] = json!(u8::MAX);
            let mut duplicate = board.clone();
            duplicate[fixture.rate] = json!(0);
            fixture.data[fixture.array] = json!([board, duplicate]);
            let bounded = fixture.miner.parse_hashboards(&HashMap::from([(
                DataField::Hashboards,
                fixture.data.clone(),
            )]));
            assert_eq!(bounded.len(), 1);
            assert_eq!(bounded[0].position, u8::MAX);
            assert_eq!(bounded[0].active, Some(true));
            fixture.data[fixture.array] = json!([{fixture.rate: 0}, {fixture.rate: 1}]);
            let fallback = fixture
                .miner
                .parse_hashboards(&HashMap::from([(DataField::Hashboards, fixture.data)]));
            assert_eq!(
                fallback
                    .iter()
                    .map(|board| board.position)
                    .collect::<Vec<_>>(),
                [0, 1]
            );
        }
    }
}
