mod api;
mod embeds;
mod gateway;
mod proxy;
mod updates;
pub use proxy::{ProxyMode, ProxySettings};
pub use updates::{UpdateCheckError, UpdateStatus};
pub mod locale;
mod timeline;
pub use embeds::{valid_url, Embed, EmbedAuthor, EmbedField, EmbedFooter};

pub use api::{
    auth_error_code, is_unauthorized, AccountBadge, AccountInfo, Api, Category, Channel, ChannelDraft, ChannelKind, ChannelOverwrite,
    Config, DirectCall, DirectCallPhase, DirectMessage, DmFolder, DmPreferences, History, Member, Profile, ProfileActivity, RecentGame, Registration,
    Relationship, RelationshipType, RichPresence, RichPresenceButton, Role, RolePatch, SearchFilters, SearchHit, SearchPage, Server,
    OnboardingSettings, OnboardingSettingsPatch, OfficialInvite, ServerInvite, InvitePreview, InviteDestination,
    RulesImage, RulesSection, RulesDocument, RulesRevision, RulesDraft, RulesChannel,
    ServerRules, InviteRules, RulesRevisionSummary,
    InviteRequirements, InviteRequirement, InviteAccountState, invite_identifier,
    ServerAccess, ServerPatch, ServerProfile,
    Session, SessionDetails, User, PAGE_SIZE,
};
pub use gateway::{watch_channel, watch_channel_measured, watch_presence, ChannelTiming, GatewayEvent, PresenceEvent};
pub use timeline::{Delta, Message, MessageReaction, ReactionChange, Timeline, TimelineChange};

mod notifications;
pub use notifications::{
    GlobalNotifications, MessageNotification, NotificationMode, NotificationPreferences,
    NotificationRule,
};

mod inbox;
pub use inbox::{InboxItem, InboxPage};

mod media;
pub use media::{deserialize_media, Media, ATTACHMENT_COUNT_LIMIT, ATTACHMENT_LIMIT};
