# Pre-game screens: server, login and characters

Status: waiting for approval. Related issue: #1238.

## Intent

A person can start eqoxide, pick a server, log in, look at the characters on the account,
create or delete a character, and enter the game. An agent can do every one of those steps
through the agent socket. Today eqoxide reads one config file, logs in once, takes the first
world server and enters as the configured character.

## Goals

- Screens for server selection, login, world selection, character select and character
  creation, in the eqoxide egui theme.
- Every pre-game function that `eq-client` offers (`eq-client/docs/login.md` is the checklist),
  apart from the non-goals below.
- The same actions and the same observable state for people and agents.
- A 3D preview of each character, wearing its equipment.
- A visible effect in the preview for every appearance option on the create screen: face, hair,
  hair color, beard, beard color, both eye colors, and the Drakkin heritage, tattoo and details.
- The same appearance on characters in the game world, drawn by the same renderer code.
- `/camp` returns to character select. `/camp desktop` quits.

## Non-goals

- Account creation screens.
- Protocols other than RoF2.
- A live 3D scene behind the login form.
- A preview standing in the character's zone. The preview stands on an eqoxide backdrop.

## Anti-goals

- A function that exists for a person and not for an agent, or the reverse.
- A picker value that changes nothing on screen.
- A password written to disk, to a log or to agent-visible state by the new screens.
- An existing `--config` launch that stops entering the game without input.

## Constraints

- eqoxide works against any EQEmu server. No server data or server code changes.
- The screens in `eqoxide-ui` depend on no net, asset or protocol crate.
- Asset sync signs in with the EQ account, so asset sync runs after login.
- Appearance assets come from `eqoxide_asset_server`, a second repository.

## Approaches

1. **Session state machine in the net thread (chosen).** Screens and agent ops send the same
   commands and read the same published state. Works headless and supports return from camp.
   Costs a rework of the one-shot handshake in `eqoxide-net/src/login.rs`.
2. **Launcher in front of the existing login.** Less rework. Listing characters needs a separate
   login, camp cannot return, and agents take a different path.
3. **Screens drive the protocol.** Quick to show. Headless agents cannot use the screens, and the
   UI and net split breaks.

## Design

### Session states

`Server` → `Login` → `World` → `CharacterSelect` ⇄ `CharacterCreate` → `EnteringWorld` →
`InWorld`

- The net thread owns the state. A command slot carries requests in, and a snapshot carries the
  state, the lists, the pending request and the last failure out.
- A refused request leaves the session in the same state with the server's reason. A create
  refusal preserves the draft.
- Back and Disconnect return to earlier states.
- A lost connection before `InWorld` returns to `Login` with the reason. A pre-game failure does
  not end the process, unless the launch is headless with no agent socket.
- A command that is illegal in the current state is rejected with the name of the state.

### Server and login

- A server preset stores a name, the login host and port, the asset server URL and the last
  account name. Presets live in `~/.config/eqoxide/servers.yaml`.
- The password stays in memory while the process runs. eqoxide needs the password again for
  asset sync and after camp.
- The world list shows every world server that the login server returns, with its status.
- `--config` with credentials and a character name runs straight through to `InWorld`. Missing
  values stop the session at the matching screen with the other values filled in.
- A config with a `character_create:` block still creates a missing character and enters the
  game, as eqoxide does today.
- A headless launch with no agent socket quits on camp, with or without `desktop`.

### Character select

- A character list with name, level, race, class and zone, with the last played character
  preselected, and Enter World, Create, Delete and Disconnect.
- The `OP_SendCharInfo` parser reads equipment and appearance, which the parser skips today.
- Delete requires the exact character name. The server sends no refusal, so success means a
  new list without the name, and a timeout reports that the delete was not confirmed.

### Character creation

- The server supplies the legal race, class, deity and city combinations and the stat
  allocations through `OP_CharacterCreateRequest`. eqoxide stores no copy of those tables.
- Name entry or a server-generated name (`OP_RandomNameGenerator`), race, class, gender,
  appearance pickers, Randomize, stat allocation with a suggested allocation, deity, city,
  optional tutorial and a review page.
- Rotate and face close-up controls on the preview.

### Agent ops

The `observe` group reports the session state, world list, character list, creation options and
last failure. A new `session` group logs in, picks a world, creates, deletes, enters and
disconnects. A login takes a preset name and reads the password from the op arguments or from
the config. Camp takes an optional `desktop` argument.

### Appearance rendering

`eq-client` draws appearance with a face material swap, a beard color overlay, `CHR_EYE` eye
textures and hair and beard item models. The RoF2 archives `lgequip.s3d` and `lgequip2.s3d`
contain hair models, beard models and eye materials with the same numbering.

Fit, attachment bones and tint rules are unverified against RoF2. The stage therefore starts
with human male end to end, from bake to screen, compared with the real client. The other races
follow. An option that the RoF2 files cannot draw gets reported, not silently dropped.

## Stages

Each stage is its own pull request or short series.

1. Session state machine, agent ops and `/camp`. No new screens.
2. Screens and the preview with equipment, face and hair color.
3. Remaining appearance options, in both repositories.

## Testing

- State machine tests against scripted server packets, including refusals and timeouts.
- Live runs on the local EQEmu stack with throwaway accounts for create and delete.
- Screenshot comparison with the real RoF2 client for appearance.

## Left to the builder

Screen layout inside the theme, Rust type and module names, op names inside the two groups,
timeout values and the split of each stage into pull requests.
