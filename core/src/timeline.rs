use serde::{de, Deserialize, Deserializer, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    #[serde(deserialize_with = "message_id", serialize_with = "serialize_message_id")]
    pub id: u64,
    pub channel_id: String,
    pub author_id: String,
    pub author_avatar_url: Option<String>,
    #[serde(default)]
    pub client_nonce: Option<String>,
    pub content: String,
    #[serde(default)]
    pub embeds: Vec<crate::Embed>,
    pub kind: String,
    pub sticker_id: Option<String>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::deserialize_media")]
    pub media: Vec<crate::Media>,
    pub ts: Option<u64>,
    pub edited_at: Option<u64>,
    #[serde(default)]
    pub reply_to_id: Option<String>,
}

impl Message {
    pub fn is_system_membership(&self) -> bool {
        matches!(self.kind.as_str(), "system_join" | "system_leave")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageReaction {
    pub emoji: String,
    pub count: u64,
    pub has_me: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionChange {
    #[serde(deserialize_with = "message_id")]
    pub message_id: u64,
    pub channel_id: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedMessage {
    #[serde(deserialize_with = "message_id")]
    pub id: u64,
    pub channel_id: String,
}

fn message_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    String::deserialize(deserializer)?
        .parse()
        .map_err(de::Error::custom)
}

fn serialize_message_id<S: serde::Serializer>(id: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(id)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "t", content = "d")]
pub enum Delta {
    #[serde(rename = "MESSAGE_CREATE")]
    Create(Message),
    #[serde(rename = "MESSAGE_UPDATE")]
    Update(Message),
    #[serde(rename = "MESSAGE_DELETE")]
    Delete(RemovedMessage),
}

impl Delta {
    pub fn channel_id(&self) -> &str {
        match self {
            Self::Create(message) | Self::Update(message) => &message.channel_id,
            Self::Delete(message) => &message.channel_id,
        }
    }

    pub fn id(&self) -> u64 {
        match self {
            Self::Create(message) | Self::Update(message) => message.id,
            Self::Delete(message) => message.id,
        }
    }
}

#[derive(Default)]
pub struct Timeline {
    items: Vec<Message>,
}

pub enum TimelineChange {
    Insert(usize),
    Update(usize),
    Remove(usize),
}

impl Timeline {
    pub fn items(&self) -> &[Message] {
        &self.items
    }

    pub fn replace(&mut self, mut items: Vec<Message>) {
        items.sort_by_key(|message| message.id);
        items.dedup_by_key(|message| message.id);
        self.items = items;
    }

    /// HTTP snapshots may have been taken before events already received over
    /// the gateway. Replay those events without rolling a newer snapshot edit back.
    pub fn replace_and_replay(&mut self, items: Vec<Message>, replay: Vec<Delta>) {
        self.replace(items);
        for event in replay {
            if let Delta::Update(update) = &event {
                if self
                    .items
                    .binary_search_by_key(&update.id, |message| message.id)
                    .ok()
                    .is_some_and(|index| self.items[index].edited_at > update.edited_at)
                {
                    continue;
                }
            }
            self.apply(event);
        }
    }

    pub fn prepend(
        &mut self,
        mut items: Vec<Message>,
        before: u64,
        replay: Vec<Delta>,
    ) -> Vec<usize> {
        let mut page = Self::default();
        items.retain(|message| message.id < before);
        let replay = replay.into_iter().filter(|event| event.id() < before).collect();
        page.replace_and_replay(items, replay);
        page.items
            .into_iter()
            .filter_map(|message| match self.apply(Delta::Create(message)) {
                Some(TimelineChange::Insert(index)) => Some(index),
                _ => None,
            })
            .collect()
    }

    pub fn apply(&mut self, delta: Delta) -> Option<TimelineChange> {
        let position = self
            .items
            .binary_search_by_key(&delta.id(), |message| message.id);
        match (delta, position) {
            (Delta::Create(message), Err(index)) => {
                self.items.insert(index, message);
                Some(TimelineChange::Insert(index))
            }
            (Delta::Update(message), Ok(index)) => {
                self.items[index] = message;
                Some(TimelineChange::Update(index))
            }
            (Delta::Delete(_), Ok(index)) => {
                self.items.remove(index);
                Some(TimelineChange::Remove(index))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: u64, content: &str) -> Message {
        Message {
            id,
            channel_id: "channel".into(),
            author_id: "author".into(),
            author_avatar_url: None,
            client_nonce: None,
            content: content.into(),
            embeds: vec![],
            kind: "text".into(),
            sticker_id: None,
            media: Vec::new(),
            ts: None,
            edited_at: None,
            reply_to_id: None,
        }
    }

    #[test]
    fn older_page_keeps_the_newer_edit_when_replaying_gateway_updates() {
        let mut timeline = Timeline::default();
        timeline.replace(vec![message(5, "current")]);
        let mut page_message = message(3, "newest edit");
        page_message.edited_at = Some(20);
        let mut old_event = message(3, "older edit");
        old_event.edited_at = Some(10);
        let indices = timeline.prepend(vec![page_message], 5, vec![Delta::Update(old_event)]);
        assert_eq!(indices, vec![0]);
        assert_eq!(timeline.items()[0].content, "newest edit");
    }

    #[test]
    fn replacing_http_history_replays_intervening_creates_edits_and_deletes() {
        let mut timeline = Timeline::default();
        let mut edited = message(1, "fresh edit");
        edited.edited_at = Some(20);
        timeline.replace_and_replay(
            vec![message(1, "stale"), message(2, "deleted")],
            vec![
                Delta::Update(edited),
                Delta::Create(message(3, "new message")),
                Delta::Delete(RemovedMessage {
                    id: 2,
                    channel_id: "channel".into(),
                }),
            ],
        );
        assert_eq!(
            timeline.items().iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert_eq!(timeline.items()[0].content, "fresh edit");
    }

    #[test]
    fn replay_keeps_wire_order_and_does_not_restore_a_deleted_reply_target() {
        let mut timeline = Timeline::default();
        timeline.replace_and_replay(
            vec![],
            vec![
                Delta::Create(message(7, "created")),
                Delta::Update(message(7, "edited")),
                Delta::Delete(RemovedMessage {
                    id: 7,
                    channel_id: "channel".into(),
                }),
            ],
        );
        assert!(timeline.items().is_empty());
    }

    #[test]
    fn snapshot_with_a_newer_edit_is_not_rolled_back_by_an_older_buffered_event() {
        let mut current = message(1, "newest");
        current.edited_at = Some(30);
        let mut older = message(1, "older");
        older.edited_at = Some(20);
        let mut timeline = Timeline::default();
        timeline.replace_and_replay(vec![current], vec![Delta::Update(older)]);
        assert_eq!(timeline.items()[0].content, "newest");
    }

    #[test]
    fn legacy_messages_and_embed_updates_share_the_timeline() {
        let legacy: Message = serde_json::from_str(r#"{"id":"1","channelId":"channel","authorId":"author","content":"Old message","kind":"text"}"#).unwrap();
        assert!(legacy.embeds.is_empty());
        let mut timeline = Timeline::default();
        timeline.replace(vec![legacy]);
        let mut updated = message(1, "");
        updated.embeds = vec![crate::Embed {
            title: Some("Card".into()),
            ..Default::default()
        }];
        assert!(matches!(
            timeline.apply(Delta::Update(updated)),
            Some(TimelineChange::Update(0))
        ));
        assert_eq!(timeline.items()[0].embeds[0].title.as_deref(), Some("Card"));
    }

    #[test]
    fn snapshot_and_gateway_create_do_not_duplicate_a_message() {
        let mut timeline = Timeline::default();
        timeline.replace(vec![message(9, "nine"), message(7, "seven")]);
        assert!(timeline.apply(Delta::Create(message(9, "nine"))).is_none());
        assert!(matches!(
            timeline.apply(Delta::Create(message(8, "eight"))),
            Some(TimelineChange::Insert(1))
        ));
        assert_eq!(
            timeline
                .items()
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            [7, 8, 9]
        );
    }

    #[test]
    fn history_uses_edits_and_deletions_received_during_loading() {
        let mut timeline = Timeline::default();
        timeline.replace(vec![message(9, "nine")]);
        assert_eq!(
            timeline.prepend(
                vec![message(7, "deleted"), message(8, "old")],
                9,
                vec![
                    Delta::Update(message(8, "new")),
                    Delta::Delete(RemovedMessage {
                        id: 7,
                        channel_id: "channel".into()
                    }),
                ],
            ),
            [0],
        );
        assert_eq!(timeline.items()[0].id, 8);
        assert_eq!(timeline.items()[0].content, "new");
        assert_eq!(timeline.items()[1].id, 9);
    }

    #[test]
    fn server_message_carries_nonce_for_outbox_reconciliation() {
        let message: Message = serde_json::from_str(
            r#"{"id":"10","channelId":"c1","authorId":"u1","content":"sent","kind":"text","clientNonce":"p_nonce123"}"#,
        ).unwrap();
        assert_eq!(message.client_nonce.as_deref(), Some("p_nonce123"));
    }

    #[test]
    fn gateway_preserves_large_message_ids_from_the_server() {
        let delta = serde_json::from_str::<Delta>(
            r#"{"t":"MESSAGE_DELETE","d":{"id":"9007199254740993","channelId":"general"}}"#,
        )
        .unwrap();
        assert_eq!(delta.id(), 9_007_199_254_740_993);
        assert_eq!(delta.channel_id(), "general");
    }
}
