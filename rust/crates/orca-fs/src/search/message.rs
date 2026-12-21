use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::fmt;

#[derive(Debug, Clone, Copy)]
pub(super) struct Submatch {
    pub(super) start: usize,
    pub(super) end: usize,
}

#[derive(Debug, Default)]
pub(super) struct ParsedLines {
    pub(super) text: Option<String>,
    pub(super) bytes: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct ParsedMatchData {
    pub(super) path_text: Option<String>,
    pub(super) path_has_object: bool,
    pub(super) lines: ParsedLines,
    pub(super) line_number: Option<u64>,
    pub(super) submatches: Vec<Submatch>,
}

#[derive(Debug, Default)]
pub(super) struct ParsedRgMessage {
    pub(super) msg_type: Option<String>,
    pub(super) data: Option<ParsedMatchData>,
}

struct SubmatchSeed;

impl<'de> DeserializeSeed<'de> for SubmatchSeed {
    type Value = Option<Submatch>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        struct SubmatchVisitor;

        impl<'de> Visitor<'de> for SubmatchVisitor {
            type Value = Option<Submatch>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a submatch object with start and end")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut start: Option<usize> = None;
                let mut end: Option<usize> = None;
                while let Some(key) = map.next_key::<&str>()? {
                    match key {
                        "start" => start = map.next_value::<Option<usize>>()?,
                        "end" => end = map.next_value::<Option<usize>>()?,
                        _ => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                match (start, end) {
                    (Some(s), Some(e)) => Ok(Some(Submatch { start: s, end: e })),
                    _ => Err(de::Error::custom("invalid rg submatch")),
                }
            }
        }

        deserializer.deserialize_map(SubmatchVisitor)
    }
}

struct BoundedSubmatchesSeed {
    pub(super) limit: usize,
}

impl<'de> DeserializeSeed<'de> for BoundedSubmatchesSeed {
    type Value = Vec<Submatch>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        struct SubmatchesVisitor {
            limit: usize,
        }

        impl<'de> Visitor<'de> for SubmatchesVisitor {
            type Value = Vec<Submatch>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an array of submatch objects")
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut out = Vec::new();
                while out.len() < self.limit {
                    match seq.next_element_seed(SubmatchSeed)? {
                        Some(Some(sub)) => out.push(sub),
                        Some(None) => return Err(de::Error::custom("invalid rg submatch")),
                        None => return Ok(out),
                    }
                }
                // Drain remaining submatches without buffering them so 1M-submatch lines stay bounded.
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(out)
            }
        }

        deserializer.deserialize_seq(SubmatchesVisitor { limit: self.limit })
    }
}

struct TextFieldSeed;

impl<'de> DeserializeSeed<'de> for TextFieldSeed {
    type Value = Option<String>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        struct PathVisitor;

        impl<'de> Visitor<'de> for PathVisitor {
            type Value = Option<String>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a path object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut text = None;
                while let Some(key) = map.next_key::<&str>()? {
                    if key == "text" {
                        text = map.next_value::<Option<String>>()?;
                    } else {
                        let _: IgnoredAny = map.next_value()?;
                    }
                }
                Ok(text)
            }
        }

        deserializer.deserialize_map(PathVisitor)
    }
}

struct LinesFieldSeed;

impl<'de> DeserializeSeed<'de> for LinesFieldSeed {
    type Value = ParsedLines;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        struct LinesVisitor;

        impl<'de> Visitor<'de> for LinesVisitor {
            type Value = ParsedLines;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a lines object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut lines = ParsedLines::default();
                while let Some(key) = map.next_key::<&str>()? {
                    match key {
                        "text" => lines.text = map.next_value::<Option<String>>()?,
                        "bytes" => lines.bytes = map.next_value::<Option<String>>()?,
                        _ => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                Ok(lines)
            }
        }

        deserializer.deserialize_map(LinesVisitor)
    }
}

struct MatchDataSeed {
    pub(super) max_submatches: usize,
}

impl<'de> DeserializeSeed<'de> for MatchDataSeed {
    type Value = ParsedMatchData;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        struct MatchDataVisitor {
            max_submatches: usize,
        }

        impl<'de> Visitor<'de> for MatchDataVisitor {
            type Value = ParsedMatchData;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a ripgrep match data object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut data = ParsedMatchData::default();
                while let Some(key) = map.next_key::<&str>()? {
                    match key {
                        "path" => {
                            data.path_has_object = true;
                            data.path_text = map.next_value_seed(TextFieldSeed)?;
                        }
                        "lines" => {
                            data.lines = map.next_value_seed(LinesFieldSeed)?;
                        }
                        "line_number" => {
                            data.line_number = map.next_value::<Option<u64>>()?;
                        }
                        "submatches" => {
                            data.submatches = map.next_value_seed(BoundedSubmatchesSeed {
                                limit: self.max_submatches,
                            })?;
                        }
                        _ => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                Ok(data)
            }
        }

        deserializer.deserialize_map(MatchDataVisitor {
            max_submatches: self.max_submatches,
        })
    }
}

pub(super) struct RgMessageSeed {
    pub(super) max_submatches: usize,
}

impl<'de> DeserializeSeed<'de> for RgMessageSeed {
    type Value = ParsedRgMessage;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        struct RgMessageVisitor {
            max_submatches: usize,
        }

        impl<'de> Visitor<'de> for RgMessageVisitor {
            type Value = ParsedRgMessage;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a ripgrep JSON message object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut msg = ParsedRgMessage::default();
                while let Some(key) = map.next_key::<&str>()? {
                    match key {
                        "type" => {
                            msg.msg_type = map.next_value::<Option<String>>()?;
                        }
                        "data" => {
                            if msg.msg_type.as_deref() == Some("match") {
                                msg.data = Some(map.next_value_seed(MatchDataSeed {
                                    max_submatches: self.max_submatches,
                                })?);
                            } else if msg.msg_type.is_some() {
                                let _: IgnoredAny = map.next_value()?;
                            } else {
                                // `data` arrived before `type`; parse bounded data in case `type` is "match".
                                msg.data = Some(map.next_value_seed(MatchDataSeed {
                                    max_submatches: self.max_submatches,
                                })?);
                            }
                        }
                        _ => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                Ok(msg)
            }
        }

        deserializer.deserialize_map(RgMessageVisitor {
            max_submatches: self.max_submatches,
        })
    }
}
