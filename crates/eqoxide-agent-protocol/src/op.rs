//! Every operation an agent can ask eqoxide for through a [`Call`](crate::call::Call), with the
//! arguments each one takes.
//!
//! An op is named `"<group>.<action>"` on the wire and carries its arguments as one object in
//! `args`. An op that takes no arguments omits `args`. A name that is not in [`Op`] or an argument
//! that does not fit its struct is answered `Invalid` with the path to the failing field.
//!
//! [`Op`] is externally tagged for serde. [`Call`](crate::call::Call) writes the tag as `op` and
//! the content as `args`.

use serde::{Deserialize, Serialize};

/// One operation and its arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Op {
    #[serde(rename = "group.roster")]
    GroupRoster,
    #[serde(rename = "group.invite")]
    GroupInvite(Named),
    #[serde(rename = "group.accept")]
    GroupAccept,
    #[serde(rename = "group.decline")]
    GroupDecline,
    #[serde(rename = "group.leave")]
    GroupLeave,
    #[serde(rename = "group.kick")]
    GroupKick(Named),
    #[serde(rename = "raid.roster")]
    RaidRoster,
    #[serde(rename = "raid.invite")]
    RaidInvite(Named),
    #[serde(rename = "raid.accept")]
    RaidAccept,
    #[serde(rename = "raid.leave")]
    RaidLeave,
    #[serde(rename = "raid.makeleader")]
    RaidMakeLeader(Named),
    #[serde(rename = "group.makeleader")]
    GroupMakeLeader(Named),

    #[serde(rename = "guild.roster")]
    GuildRoster,
    #[serde(rename = "guild.invite")]
    GuildInvite(Named),
    #[serde(rename = "guild.accept")]
    GuildAccept,
    #[serde(rename = "guild.leave")]
    GuildLeave,
    #[serde(rename = "guild.remove")]
    GuildRemove(Named),

    #[serde(rename = "merchant.open")]
    MerchantOpen(MerchantOpen),
    #[serde(rename = "merchant.close")]
    MerchantClose,
    #[serde(rename = "merchant.list")]
    MerchantList,
    #[serde(rename = "merchant.buy")]
    MerchantBuy(MerchantBuy),
    #[serde(rename = "merchant.sell")]
    MerchantSell(MerchantSell),

    #[serde(rename = "quests.log")]
    QuestsLog,
    #[serde(rename = "quests.completed")]
    QuestsCompleted,
    #[serde(rename = "quests.offers")]
    QuestsOffers,
    #[serde(rename = "quests.accept")]
    QuestsAccept(TaskRef),
    #[serde(rename = "quests.decline")]
    QuestsDecline,
    #[serde(rename = "quests.cancel")]
    QuestsCancel(TaskRef),

    #[serde(rename = "social.friends")]
    SocialFriends,
    #[serde(rename = "social.edit_friends")]
    SocialEditFriends(FriendsEdit),
    #[serde(rename = "social.random")]
    SocialRandom(SocialRandom),
    #[serde(rename = "chat.emote")]
    ChatEmote(ChatEmote),
    #[serde(rename = "combat.assist")]
    CombatAssist(CombatAssist),
    #[serde(rename = "social.presence")]
    SocialPresence(SocialPresence),

    #[serde(rename = "trainer.open")]
    TrainerOpen(TrainerOpen),
    #[serde(rename = "trainer.list")]
    TrainerList,
    #[serde(rename = "trainer.train")]
    TrainerTrain(TrainerTrain),
    #[serde(rename = "trainer.close")]
    TrainerClose,

    #[serde(rename = "hotbar.list")]
    HotbarList,
    #[serde(rename = "hotbar.set")]
    HotbarSet(HotbarSet),
    #[serde(rename = "hotbar.clear")]
    HotbarClear(HotbarSlot),
    #[serde(rename = "hotbar.press")]
    HotbarPress(HotbarSlot),

    #[serde(rename = "combat.ability")]
    CombatAbility(CombatAbility),
    #[serde(rename = "consent.grant")]
    ConsentGrant(Named),
    #[serde(rename = "consent.deny")]
    ConsentDeny(Named),
    #[serde(rename = "duel.status")]
    DuelStatus,
    #[serde(rename = "duel.request")]
    DuelRequest(DuelRequest),
    #[serde(rename = "duel.accept")]
    DuelAccept,
    #[serde(rename = "duel.decline")]
    DuelDecline,

    #[serde(rename = "combat.memorize")]
    CombatMemorize(CombatMemorize),
    #[serde(rename = "combat.delete_spell")]
    CombatDeleteSpell(CombatDeleteSpell),
    #[serde(rename = "combat.swap_spell")]
    CombatSwapSpell(CombatSwapSpell),
    #[serde(rename = "combat.scribe")]
    CombatScribe(CombatScribe),

    #[serde(rename = "interact.hail")]
    InteractHail(InteractHail),
    #[serde(rename = "interact.say")]
    InteractSay(InteractSay),
    #[serde(rename = "interact.loot")]
    InteractLoot(InteractLoot),
    #[serde(rename = "interact.give")]
    InteractGive(InteractGive),
    #[serde(rename = "interact.click_door")]
    InteractClickDoor(InteractClickDoor),
    #[serde(rename = "interact.run")]
    InteractRun,
    #[serde(rename = "interact.walk")]
    InteractWalk,
    #[serde(rename = "interact.dialogue")]
    InteractDialogue(InteractDialogue),
    #[serde(rename = "interact.read")]
    InteractRead(InteractRead),
    #[serde(rename = "interact.inspect")]
    InteractInspect(InteractInspect),
    #[serde(rename = "observe.inspect")]
    ObserveInspect,
    #[serde(rename = "interact.rez")]
    InteractRez(InteractRez),
    #[serde(rename = "interact.pickup")]
    InteractPickup(InteractPickup),
    #[serde(rename = "interact.drop")]
    InteractDrop,
    #[serde(rename = "tradeskill.combine")]
    TradeskillCombine(TradeskillCombine),

    #[serde(rename = "observe.inventory")]
    ObserveInventory,
    #[serde(rename = "observe.messages")]
    ObserveMessages(ObserveMessages),
    #[serde(rename = "observe.dialogue")]
    ObserveDialogue,
    #[serde(rename = "observe.spells")]
    ObserveSpells,
    #[serde(rename = "observe.skills")]
    ObserveSkills,
    #[serde(rename = "observe.doors")]
    ObserveDoors,
    #[serde(rename = "observe.zone_entrances")]
    ObserveZoneEntrances,
    #[serde(rename = "observe.zone_exits")]
    ObserveZoneExits,
    #[serde(rename = "observe.item_text")]
    ObserveItemText,
    #[serde(rename = "observe.characters")]
    ObserveCharacters,
    #[serde(rename = "observe.rez_offer")]
    ObserveRezOffer,
    #[serde(rename = "observe.ground")]
    ObserveGround,
    #[serde(rename = "observe.who")]
    ObserveWho,
    #[serde(rename = "observe.frame")]
    ObserveFrame,

    #[serde(rename = "session.save_server")]
    SessionSaveServer(SaveServer),
    #[serde(rename = "session.remove_server")]
    SessionRemoveServer(Named),
    #[serde(rename = "session.connect")]
    SessionConnect(SessionConnect),
    #[serde(rename = "session.pick_world")]
    SessionPickWorld(PickWorld),
    #[serde(rename = "session.begin_create")]
    SessionBeginCreate,
    #[serde(rename = "session.cancel_create")]
    SessionCancelCreate,
    #[serde(rename = "session.roll_name")]
    SessionRollName(RollName),
    #[serde(rename = "session.create")]
    SessionCreate(Box<SessionCreate>),
    #[serde(rename = "session.delete")]
    SessionDelete(Named),
    #[serde(rename = "session.enter")]
    SessionEnter(Named),
    #[serde(rename = "session.disconnect")]
    SessionDisconnect,
    #[serde(rename = "observe.session")]
    ObserveSession,

    #[serde(rename = "events.read")]
    EventsRead(EventsRead),

    /// A call whose `op` or `args` did not parse, with the reason. The host answers `Invalid`. A
    /// caller never builds this variant and it is never written to the wire.
    #[serde(skip)]
    Unreadable(String),
}

/// A password argument. `Debug` does not show the value.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Password(pub String);

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(..)")
    }
}

/// `session.connect`: select a server and log in.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionConnect {
    /// Preset name from `servers.yaml`. Defaults to the server already selected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Defaults to the last user name of the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Omit to select the server without a login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Password>,
}

/// `session.save_server`: store one server in `servers.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveServer {
    pub name: String,
    pub login_host: String,
    pub login_port: u16,
    pub world_port: u16,
    pub asset_server_url: String,
    /// Defaults to the last user name that the entry stores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_username: Option<String>,
}

/// `session.pick_world`: enter one world of the server list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickWorld {
    pub id: u32,
}

/// `session.roll_name`: ask the server for a random name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollName {
    pub race: u32,
    /// 0 is male, 1 is female.
    pub gender: u32,
}

/// `session.create`: create a character. `observe.session` lists the accepted combinations.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCreate {
    pub name: String,
    pub race: u32,
    pub class: u32,
    pub gender: u32,
    pub deity: u32,
    /// Zone id of the start city.
    pub start_zone: u32,
    #[serde(rename = "str")]
    pub str_: u32,
    pub sta: u32,
    pub agi: u32,
    pub dex: u32,
    pub wis: u32,
    #[serde(rename = "int")]
    pub int_: u32,
    pub cha: u32,
    #[serde(default)]
    pub face: u32,
    #[serde(default)]
    pub hairstyle: u32,
    #[serde(default)]
    pub haircolor: u32,
    #[serde(default)]
    pub beard: u32,
    #[serde(default)]
    pub beardcolor: u32,
    #[serde(default)]
    pub eyecolor1: u32,
    #[serde(default)]
    pub eyecolor2: u32,
    #[serde(default)]
    pub drakkin_heritage: u32,
    #[serde(default)]
    pub drakkin_tattoo: u32,
    #[serde(default)]
    pub drakkin_details: u32,
    /// 1 starts the character in the tutorial zone.
    #[serde(default)]
    pub tutorial: u32,
}

/// A player to act on, by name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Named {
    pub name: String,
}

/// `duel.request`: challenge another player to a duel (#1234).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuelRequest {
    /// The player's spawn id.
    pub id: u32,
}

/// `merchant.open`: open the window of a nearby merchant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MerchantOpen {
    /// Merchant NPC name, fuzzy-matched.
    pub merchant: String,
}

/// `merchant.buy`: buy the item in one merchant slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MerchantBuy {
    /// Merchant NPC name, fuzzy-matched.
    pub merchant: String,
    /// Merchant inventory slot of the item, from `merchant.list`.
    pub slot: u32,
}

/// `merchant.sell`: sell the item in one inventory slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MerchantSell {
    /// Merchant NPC name, fuzzy-matched.
    pub merchant: String,
    /// Player inventory wire slot of the item, as `observe.inventory` reports it.
    pub slot: u32,
    /// Number to sell from the slot. Defaults to 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<u32>,
}

/// A task, by id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRef {
    pub task_id: u32,
}

/// `social.edit_friends`: add or remove one name. Exactly one of the two is set.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FriendsEdit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove: Option<String>,
}

/// `trainer.open`: open the skill window of a nearby guildmaster. Exactly one of the two names is
/// set.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainerOpen {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trainer: Option<String>,
}

/// `trainer.train`: train one point of a skill at the open trainer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainerTrain {
    pub skill_id: u32,
}

/// `combat.ability`: trigger a skill ability (#1227).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombatAbility {
    /// One of `bind_wound`, `sneak`, `hide`, `feign_death`, `forage`, `mend`, `taunt`, `disarm`.
    pub ability: String,
    /// Spawn id the ability acts on. Defaults to the current target; `bind_wound` falls back to
    /// yourself, the others that need a target are refused without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<u32>,
}

/// `combat.memorize`: memorize a scribed spell into a gem.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombatMemorize {
    pub spell_id: u32,
    /// Gem index, 0 to 8.
    pub gem: u32,
}

/// `combat.delete_spell`: permanently remove the spell in a spellbook slot (#1237).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombatDeleteSpell {
    /// 0-based book slot, 0 to 719.
    pub slot: u16,
    /// Must be `true`: deleting a spell cannot be undone (the scroll is not returned).
    #[serde(default)]
    pub confirm: bool,
}

/// `combat.swap_spell`: exchange two spellbook slots (#1237). The second may be empty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombatSwapSpell {
    pub from: u32,
    pub to: u32,
}

/// `combat.scribe`: scribe a spell scroll into the spellbook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombatScribe {
    pub spell_id: u32,
    /// Spellbook slot. Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u32>,
    /// Inventory wire slot of the scroll. Omit only when the scroll is already on the cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<u32>,
}

/// `interact.hail`: hail an NPC.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractHail {
    /// NPC name, fuzzy-matched. Omit to hail the nearest NPC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What a hotbutton does when pressed (#1231).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HotAction {
    /// Cast the spell in memorized gem `gem` (0-based).
    Cast { gem: u8 },
    /// Cast the clicky effect of the item in inventory wire slot `slot`.
    CastItem { slot: u32 },
    /// Use an ability by the name `combat.ability` takes.
    Ability { ability: String },
    /// Say `text` on the Say channel.
    Say { text: String },
}

/// `hotbar.set`: bind a hotbutton. `index` is 0-9.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HotbarSet {
    pub index: u8,
    /// Shown in `hotbar.list`; defaults to a description of the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub action: HotAction,
}

/// `hotbar.clear` and `hotbar.press`: name one hotbutton, 0-9.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HotbarSlot {
    pub index: u8,
}

/// `interact.say`: say text on the Say channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractSay {
    pub text: String,
}

/// `interact.loot`: loot a corpse. At most one of the two is set.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractLoot {
    /// Corpse spawn id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    /// Corpse name, fuzzy-matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `interact.give`: give the item in one inventory slot to an NPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractGive {
    /// NPC name, fuzzy-matched.
    pub npc: String,
    /// Inventory wire slot of the item.
    pub from: u32,
}

/// `interact.click_door`: click a door. Exactly one of the two is set.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractClickDoor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub door_id: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `interact.dialogue`: answer an open dialogue. Exactly one of the two is set.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractDialogue {
    /// Index into `observe.dialogue`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// `interact.read`: read the book or note in one inventory slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractRead {
    pub slot: i32,
}

/// `interact.inspect`: ask to see another player's equipment (#1235).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractInspect {
    /// The player's spawn id.
    pub id: u32,
}

/// `interact.rez`: answer the pending resurrection offer (`observe.rez_offer`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractRez {
    /// `true` accepts the resurrection, `false` declines it.
    pub accept: bool,
}

/// `interact.pickup`: pick up a ground item listed by `observe.ground`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractPickup {
    /// The object's `drop_id` from `observe.ground`.
    pub id: u32,
}

/// `social.random`: `/random` — roll a number that the server broadcasts to nearby players.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SocialRandom {
    /// Lower bound; omit both bounds for the server's 0–100 default.
    pub low: Option<u32>,
    /// Upper bound.
    pub high: Option<u32>,
}

/// `chat.emote`: `/emote` — a custom emote line shown to nearby players.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatEmote {
    pub text: String,
}

/// `combat.assist`: `/assist` — ask the server for the target of a mob or player.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombatAssist {
    /// Spawn to assist; omit to assist the spawn you currently target.
    pub target: Option<u32>,
}

/// `social.presence`: set `/afk` and/or anonymity. At least one field is required.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SocialPresence {
    /// `true` marks you away from keyboard, `false` clears it.
    pub afk: Option<bool>,
    /// `"off"`, `"anon"` or `"roleplay"`. Roleplay needs anonymity off first.
    pub anon: Option<String>,
}

/// `tradeskill.combine`: combine the items inside a carried container.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TradeskillCombine {
    /// General-inventory slot (23-32) of the container (bag, toolkit) holding the components.
    pub slot: u32,
}

/// `observe.messages`: read the message log.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObserveMessages {
    /// Only lines of this kind, such as `npc`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// A category of the event feed, the bucket an event is filed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventCategory {
    Action,
    Chat,
    Combat,
    Consent,
    Duel,
    Ground,
    Group,
    Loot,
    Merchant,
    Navigate,
    Raid,
    Rez,
    Spellbook,
    Tradeskill,
}

impl EventCategory {
    /// The name an event carries in its `category` field.
    pub fn as_str(self) -> &'static str {
        match self {
            EventCategory::Action => "action",
            EventCategory::Chat => "chat",
            EventCategory::Combat => "combat",
            EventCategory::Consent => "consent",
            EventCategory::Duel => "duel",
            EventCategory::Ground => "ground",
            EventCategory::Group => "group",
            EventCategory::Loot => "loot",
            EventCategory::Merchant => "merchant",
            EventCategory::Navigate => "navigate",
            EventCategory::Raid => "raid",
            EventCategory::Rez => "rez",
            EventCategory::Spellbook => "spellbook",
            EventCategory::Tradeskill => "tradeskill",
        }
    }
}

/// `events.read`: read the async event feed.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsRead {
    /// Only events in this category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<EventCategory>,
    /// Only events with an id greater than this cursor. Ids are 1-based.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// Block up to this many seconds, capped at 30, for a matching event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<u64>,
    /// 1 for only events addressed to the player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directed: Option<u8>,
}

/// Why [`Op::from_wire`] could not read an op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// The name is not an op.
    UnknownOp(String),
    /// The name is an op and its arguments do not fit, with the path to the failing field.
    Arguments(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::UnknownOp(name) => write!(f, "unknown op `{name}`"),
            ReadError::Arguments(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for ReadError {}

impl Op {
    /// Whether the op changes the session, so that its outcome is tracked. Reads and the
    /// client-local friends list are not.
    pub fn is_tracked(&self) -> bool {
        matches!(
            self,
            Op::GroupInvite(_) | Op::GroupAccept | Op::GroupDecline | Op::GroupLeave | Op::GroupKick(_)
                | Op::GroupMakeLeader(_) | Op::RaidInvite(_) | Op::RaidAccept | Op::RaidLeave | Op::RaidMakeLeader(_)
                | Op::HotbarPress(_) | Op::GuildInvite(_) | Op::GuildAccept | Op::GuildLeave
                | Op::GuildRemove(_) | Op::MerchantOpen(_) | Op::MerchantClose | Op::MerchantBuy(_)
                | Op::MerchantSell(_) | Op::QuestsAccept(_) | Op::QuestsDecline | Op::QuestsCancel(_)
                | Op::TrainerOpen(_) | Op::TrainerTrain(_) | Op::TrainerClose | Op::CombatMemorize(_) | Op::CombatAbility(_)
                | Op::CombatScribe(_) | Op::CombatDeleteSpell(_) | Op::CombatSwapSpell(_) | Op::InteractHail(_) | Op::InteractSay(_) | Op::InteractLoot(_)
                | Op::InteractGive(_) | Op::InteractClickDoor(_) | Op::InteractRun | Op::InteractWalk
                | Op::InteractDialogue(_) | Op::InteractRead(_) | Op::InteractRez(_)
                | Op::ConsentGrant(_) | Op::ConsentDeny(_) | Op::DuelRequest(_) | Op::DuelAccept | Op::DuelDecline | Op::InteractInspect(_)
                | Op::InteractPickup(_) | Op::InteractDrop
                | Op::SocialRandom(_) | Op::ChatEmote(_) | Op::CombatAssist(_)
                | Op::SocialPresence(_)
                | Op::TradeskillCombine(_)
        )
    }

    /// Whether a later game event, rather than admission, confirms the outcome of the op.
    pub fn is_awaited(&self) -> bool {
        matches!(self, Op::MerchantOpen(_) | Op::MerchantBuy(_) | Op::InteractGive(_))
    }

    /// Reads the op named `name` with its `args`, or the [`ReadError`] that says why it does not
    /// parse. An argument error names the failing field. An op whose arguments are all optional
    /// reads without `args`, as if `args` were an empty object.
    pub fn from_wire(name: &str, args: Option<serde_json::Value>) -> Result<Op, ReadError> {
        let read = |tagged: serde_json::Value| -> Result<Op, ReadError> {
            serde_path_to_error::deserialize(tagged).map_err(|e| {
                // an error at the root of the tagged value is the tag itself failing to name an op
                if e.path().iter().next().is_none() && e.to_string().contains("unknown variant") {
                    ReadError::UnknownOp(name.to_owned())
                } else {
                    ReadError::Arguments(e.to_string())
                }
            })
        };
        let with_args = |args: serde_json::Value| {
            let mut map = serde_json::Map::new();
            map.insert(name.to_owned(), args);
            serde_json::Value::Object(map)
        };
        match args {
            Some(args) => read(with_args(args)),
            None => read(serde_json::Value::String(name.to_owned()))
                .or_else(|first| read(with_args(serde_json::json!({}))).map_err(|_| first)),
        }
    }

    /// The wire name of this op and its arguments, or `None` for an [`Op::Unreadable`].
    pub fn to_wire(&self) -> Option<(String, Option<serde_json::Value>)> {
        match serde_json::to_value(self).ok()? {
            serde_json::Value::String(name) => Some((name, None)),
            serde_json::Value::Object(map) if map.len() == 1 => {
                let (name, args) = map.into_iter().next()?;
                Some((name, Some(args)))
            }
            _ => None,
        }
    }

    /// The wire name of this op, such as `merchant.buy`. An [`Op::Unreadable`] is named
    /// `unreadable`.
    pub fn name(&self) -> String {
        self.to_wire().map_or_else(|| "unreadable".to_owned(), |(name, _)| name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_op_with_arguments_reads_and_writes_one_object() {
        let op = Op::MerchantBuy(MerchantBuy { merchant: "Vendor".into(), slot: 3 });
        let args = json!({"merchant": "Vendor", "slot": 3});
        assert_eq!(op.to_wire(), Some(("merchant.buy".to_owned(), Some(args.clone()))));
        assert_eq!(Op::from_wire("merchant.buy", Some(args)).unwrap(), op);
    }

    #[test]
    fn an_op_without_arguments_has_no_args() {
        assert_eq!(Op::MerchantList.to_wire(), Some(("merchant.list".to_owned(), None)));
        assert_eq!(Op::from_wire("merchant.list", None).unwrap(), Op::MerchantList);
    }

    #[test]
    fn a_malformed_argument_names_its_field() {
        let err = Op::from_wire("merchant.buy", Some(json!({"merchant": "V", "slot": "x"}))).unwrap_err();
        assert!(err.to_string().contains("slot"), "{err}");
    }

    #[test]
    fn a_misspelled_field_is_refused() {
        assert!(Op::from_wire("merchant.buy", Some(json!({"merchant": "V", "slot": 1, "slott": 2}))).is_err());
    }

    #[test]
    fn an_op_with_only_optional_arguments_reads_without_args() {
        assert_eq!(
            Op::from_wire("interact.hail", None).unwrap(),
            Op::InteractHail(InteractHail::default())
        );
        assert!(Op::from_wire("merchant.buy", None).is_err());
    }

    #[test]
    fn an_unknown_op_is_refused() {
        assert_eq!(Op::from_wire("no.such", None), Err(ReadError::UnknownOp("no.such".into())));
        assert_eq!(
            Op::from_wire("no.such", Some(json!({"a": 1}))),
            Err(ReadError::UnknownOp("no.such".into()))
        );
    }

    #[test]
    fn an_unknown_category_is_an_argument_error_not_an_unknown_op() {
        let err = Op::from_wire("events.read", Some(json!({"category": "bogus"}))).unwrap_err();
        assert!(matches!(&err, ReadError::Arguments(why) if why.contains("category")), "{err}");
    }

    #[test]
    fn every_category_reads_and_names_itself() {
        for name in ["action", "chat", "combat", "consent", "duel", "ground", "group", "loot", "merchant", "navigate", "raid", "rez", "spellbook", "tradeskill"] {
            let op = Op::from_wire("events.read", Some(json!({"category": name}))).unwrap();
            let Op::EventsRead(read) = op else { panic!("not events.read") };
            assert_eq!(read.category.unwrap().as_str(), name);
        }
    }

    #[test]
    fn every_wire_name_round_trips() {
        let names = [
            "group.roster", "guild.roster", "merchant.list", "quests.log", "observe.inventory",
            "observe.who", "observe.frame", "interact.run", "trainer.close",
        ];
        for name in names {
            assert_eq!(Op::from_wire(name, None).unwrap().name(), name);
        }
    }

    #[test]
    fn an_unreadable_op_has_no_wire_form() {
        assert_eq!(Op::Unreadable("x".into()).to_wire(), None);
    }
}
