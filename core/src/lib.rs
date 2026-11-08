mod api;
mod gateway;
pub mod locale;
mod timeline;
mod embeds;
pub use embeds::{Embed, EmbedAuthor, EmbedFooter, EmbedField, valid_url};

pub use api::{
    auth_error_code, is_unauthorized, Api, Category, Channel, ChannelDraft, ChannelOverwrite, Config, DirectMessage, DmFolder, DmPreferences,
    History, SearchFilters, SearchHit, SearchPage, Member, Profile, Registration, Relationship, RelationshipType, Role, RolePatch, Server,
    ServerAccess, ServerPatch, ServerProfile, Session, SessionDetails, User, PAGE_SIZE,
};
pub use gateway::{watch_channel, watch_presence, GatewayEvent, PresenceEvent};
pub use timeline::{Delta, Message, Timeline, TimelineChange};

mod notifications;
pub use notifications::{GlobalNotifications, NotificationMode, NotificationPreferences, NotificationRule, MessageNotification};

mod inbox;
pub use inbox::{InboxItem, InboxPage};
