//! The work between an accepted login and the server list.

use std::path::PathBuf;
use std::sync::Arc;

use crate::app::{AssetAccount, AssetLogin};
use crate::eq_net::session::driver::AuthHook;

/// Returns an [`AuthHook`] that stores the user name in the preset of the server, then calls `sync`
/// for an asset server or an account that `account` does not store.
///
/// A server with no asset server URL uses `default_url`. `presets` is the path of `servers.yaml`.
pub fn auth_hook(
    account: AssetAccount,
    default_url: String,
    presets: PathBuf,
    sync: impl Fn(&AssetLogin) -> Result<(), String> + Send + Sync + 'static,
) -> AuthHook {
    Arc::new(move |server, user, password| {
        if let Err(e) = eqoxide_core::servers::record_login(&presets, server, user) {
            tracing::warn!("servers: could not write {}: {e}", presets.display());
        }
        let url = match server.asset_server_url.as_str() {
            "" => default_url.clone(),
            url => url.to_string(),
        };
        let login = AssetLogin { url, user: user.to_string(), password: password.expose().to_string() };
        if account.stores(&login) {
            return Ok(());
        }
        sync(&login)?;
        account.set(login);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use eqoxide_core::session::{Secret, ServerTarget};
    use std::sync::Mutex;

    fn target(asset_server_url: &str) -> ServerTarget {
        ServerTarget {
            name: "home".into(),
            login_host: "h".into(),
            login_port: 1,
            world_port: 2,
            asset_server_url: asset_server_url.into(),
        }
    }

    /// Returns a hook over `presets`, and the URL and user name of each sync it runs.
    fn recording_hook(presets: PathBuf) -> (AuthHook, AssetAccount, Arc<Mutex<Vec<String>>>) {
        let account = AssetAccount::default();
        let synced: Arc<Mutex<Vec<String>>> = Default::default();
        let log = synced.clone();
        let hook = auth_hook(account.clone(), "default-url".into(), presets, move |login| {
            log.lock().unwrap().push(format!("{} {}", login.url, login.user));
            Ok(())
        });
        (hook, account, synced)
    }

    #[test]
    fn assets_come_from_the_asset_server_of_the_selected_server() {
        let (hook, account, synced) = recording_hook("/nonexistent/servers.yaml".into());
        hook(&target("home-url"), "bob", &Secret::new("pw")).unwrap();
        assert_eq!(*synced.lock().unwrap(), ["home-url bob"]);
        assert_eq!(account.wait().url, "home-url");
    }

    #[test]
    fn a_second_login_syncs_only_for_another_server_or_account() {
        let (hook, _, synced) = recording_hook("/nonexistent/servers.yaml".into());
        for (url, user) in [("", "bob"), ("", "bob"), ("away-url", "bob"), ("away-url", "sue")] {
            hook(&target(url), user, &Secret::new("pw")).unwrap();
        }
        assert_eq!(*synced.lock().unwrap(), ["default-url bob", "away-url bob", "away-url sue"]);
    }

    #[test]
    fn a_login_stores_the_user_name_in_the_preset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.yaml");
        std::fs::write(
            &path,
            "- name: home\n  login_host: h\n  login_port: 1\n  world_port: 2\n  asset_server_url: u\n",
        ).unwrap();
        let (hook, _, _) = recording_hook(path.clone());
        hook(&target("u"), "sue", &Secret::new("pw")).unwrap();
        let presets = eqoxide_core::servers::load_presets(&path).unwrap();
        assert_eq!(presets[0].last_username.as_deref(), Some("sue"));
    }
}
