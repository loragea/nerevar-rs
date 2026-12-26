//! The hosts somebody is a co-admin of, and the token for each.
//!
//! A token can change what a whole group of players downloads, so it has a
//! file of its own beside `config.json`, whose contents go to the web view.
//! It leaves this module only inside an [`AdminClient`] for the address it was
//! entered with, or for one of the same host: one co-admin's token is good for every
//! server of it. That address may be a server's own. The host is then the one above
//! it, once both have said so ([`SavedHosts::read_servers`]).
//!
//! The web view names a host by its id ([`SavedHost`]) and a server by its address, as
//! its page shows it. What the page asks for goes there or is refused: a saved address
//! can turn out to be that of another server while a page is open.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::client::AdminClient;
use super::problem::{AdminProblem, AdminProblemKind};
use super::server::{read_server, read_status, ManagedServer};
use super::servers::{
    address_above, may_be_below_the_host, read_servers, server_address, HostServers,
};
use crate::admin::write_private;
use crate::data::{InstanceConfig, LerevarConfig};
use crate::sync_client::{base_url, resolve_reachable_host};

const HOSTS_FILE: &str = "co-admin-hosts.json";

const MAX_TOKEN_LENGTH: usize = 256;

/// Neither `Debug` nor `TS`, so that it is not printed or exported by mistake.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostRecord {
    id: String,
    /// As [`AdminAddress::address`], and what the co-admin has confirmed.
    address: String,
    /// The name of the server that `address` is, if it is not the host's own.
    #[serde(default)]
    server: Option<String>,
    /// Other addresses that led here ([`FoundAddress::looked_for`]). They tell
    /// which joined servers this host runs, and no token is sent to them.
    #[serde(default)]
    also_at: Vec<String>,
    /// What the host last called its first server.
    #[serde(default)]
    server_name: Option<String>,
    token: String,
}

impl HostRecord {
    /// The host's own address. Worked out anew each time, so that it is never more
    /// than one step away from what was confirmed.
    fn host_address(&self) -> String {
        let above = self.server.as_deref();
        let above = above.and_then(|name| address_above(&self.address, name));
        above.unwrap_or_else(|| self.address.clone())
    }

    /// `address`, which led to `self.address`, without the name of the server there.
    fn without_server(&self, address: &str) -> String {
        let above = self.server.as_deref();
        let above = above.and_then(|name| address_above(address, name));
        above.unwrap_or_else(|| address.to_string())
    }

    /// Which server of this host is at `address`, and how much of that is the host's
    /// own address.
    fn server_at(&self, address: &str) -> Option<(usize, String)> {
        let also = self.also_at.iter().map(|also| self.without_server(also));
        let hosts = std::iter::once(self.host_address()).chain(also);
        hosts
            .filter_map(|host| {
                let name = name_at(&host, address)?;
                Some((host.len(), name.to_string()))
            })
            .max()
    }

    /// The one entry for this host, which `others` are for as well. The token is this
    /// one's, and joined servers are recognised by what each of them knew.
    fn instead_of(mut self, others: &[HostRecord]) -> Self {
        let own = self.host_address();
        let mut also_at: Vec<String> = Vec::new();
        for entry in others.iter().chain([&self]) {
            let name = name_at(&own, &entry.address).filter(|name| !name.is_empty());
            let entry = HostRecord {
                server: name.map(str::to_string),
                ..entry.clone()
            };
            for also in &entry.also_at {
                let also = entry.without_server(also);
                if also != own && !also_at.contains(&also) {
                    also_at.push(also);
                }
            }
        }
        self.also_at = also_at;
        self
    }
}

#[derive(Default, Serialize, Deserialize)]
struct HostsFile {
    #[serde(default)]
    hosts: Vec<HostRecord>,
}

/// A saved host as everybody but the HTTP client sees it: without the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SavedHost {
    pub id: String,
    /// The host's own.
    #[serde(flatten)]
    pub address: AdminAddress,
    /// What the host calls its first server.
    pub server_name: Option<String>,
    /// The joined servers that are at this address, or directly below it. Whether the
    /// host has one below it, only its list of servers can say.
    pub joined: Vec<JoinedServer>,
}

/// A server that this player has joined and is a co-admin of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JoinedServer {
    pub instance_id: String,
    /// Its name in the host's address, and empty for the first.
    pub server: String,
}

/// Where a token is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminAddress {
    /// A full `http(s)://` address, written out in plain ASCII.
    pub address: String,
    /// Whether others on the way there can read the token.
    pub readable_on_the_way: bool,
}

/// What [`AdminAddress::find`] came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FoundAddress {
    #[serde(flatten)]
    pub address: AdminAddress,
    /// The address that was typed, written out. A server that was joined with it
    /// is still known by it, also if it leads to another one.
    pub looked_for: String,
}

impl AdminAddress {
    /// The address that `host`, as somebody types it, stands for.
    pub fn of(host: &str, port: u16) -> Result<Self, String> {
        let base = base_url(host, port)?;
        let url = Url::parse(&base).map_err(|error| format!("{base} is no address: {error}."))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err("The address must not contain a user name or password.".to_string());
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err("The address must not contain a ? or a #.".to_string());
        }
        let name = url.host_str().ok_or(format!("{base} names no host."))?;
        let loopback = name == "localhost"
            || name
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        Ok(Self {
            address: url.as_str().trim_end_matches('/').to_string(),
            readable_on_the_way: url.scheme() != "https" && !loopback,
        })
    }

    /// [`AdminAddress::of`] for the address that answers: a bare name that is
    /// only reached over HTTPS becomes that, as when a server is joined, and an
    /// address that sends its visitors to the same host over HTTPS becomes that
    /// too. No token is sent, so its owner sees first where it will go.
    pub async fn find(host: &str, port: u16) -> Result<FoundAddress, AdminProblem> {
        // Checked first, so that an address that will not do is not contacted.
        let looked_for = Self::of(host, port).map_err(AdminProblem::local)?.address;
        let unreachable =
            |message: String| AdminProblem::new(AdminProblemKind::Unreachable, message);
        let host = resolve_reachable_host(host, port)
            .await
            .map_err(unreachable)?;
        let found = Self::of(&host, port).map_err(AdminProblem::local)?;
        Ok(FoundAddress {
            address: found.moved_to_https().await.unwrap_or(found),
            looked_for,
        })
    }

    async fn moved_to_https(&self) -> Option<Self> {
        if self.address.starts_with("https://") {
            return None;
        }
        let reply = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .ok()?
            .get(format!("{}/ping", self.address))
            .send()
            .await
            .ok()?;
        if !reply.status().is_redirection() {
            return None;
        }
        let location = reply.headers().get(reqwest::header::LOCATION)?;
        let target = Self::of(location.to_str().ok()?.strip_suffix("/ping")?, 443).ok()?;
        let host_of = |address: &str| Url::parse(address).ok()?.host_str().map(str::to_string);
        (target.address.starts_with("https://")
            && host_of(&target.address) == host_of(&self.address))
        .then_some(target)
    }
}

/// The file with the saved hosts. One for the whole app, since a change reads
/// the file and writes it back.
pub struct SavedHosts {
    path: PathBuf,
    changing: Mutex<()>,
}

impl SavedHosts {
    /// The hosts kept beside this `config.json`.
    pub fn beside(config_path: &Path) -> Self {
        Self {
            path: config_path.with_file_name(HOSTS_FILE),
            changing: Mutex::new(()),
        }
    }

    pub fn list(&self, config: &LerevarConfig) -> Result<Vec<SavedHost>, AdminProblem> {
        let joined: Vec<(&InstanceConfig, String)> = config
            .synced_instances
            .iter()
            .flatten()
            .filter_map(|instance| {
                let host = instance.remote_host.as_deref()?;
                let address = AdminAddress::of(host, instance.remote_sync_port?).ok()?;
                Some((instance, address.address))
            })
            .collect();
        let records = self.read()?;
        let mut hosts = records
            .iter()
            .map(|record| {
                Ok(SavedHost {
                    id: record.id.clone(),
                    address: AdminAddress::of(&record.host_address(), 0)
                        .map_err(AdminProblem::local)?,
                    server_name: record.server_name.clone(),
                    joined: Vec::new(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        for (instance, address) in joined {
            // One host may be saved below another. The nearer one it is.
            let at = |(index, record): (usize, &HostRecord)| {
                let (length, server) = record.server_at(&address)?;
                Some((length, std::cmp::Reverse(index), server))
            };
            let nearest = records.iter().enumerate().filter_map(at).max();
            if let Some((_, std::cmp::Reverse(index), server)) = nearest {
                hosts[index].joined.push(JoinedServer {
                    instance_id: instance.id.clone(),
                    server,
                });
            }
        }
        Ok(hosts)
    }

    /// Saves `token` for `address`, once the host there has accepted it. A
    /// host that is saved already keeps its id and gets the new token.
    /// `looked_for` is [`FoundAddress::looked_for`].
    pub async fn add(
        &self,
        address: &str,
        looked_for: &str,
        token: &str,
    ) -> Result<String, AdminProblem> {
        let written_out = |address: &str| {
            AdminAddress::of(address, 0)
                .map(|address| address.address)
                .map_err(AdminProblem::local)
        };
        let address = written_out(address)?;
        let looked_for = written_out(looked_for)?;
        let token = token.trim();
        if token.is_empty()
            || token.len() > MAX_TOKEN_LENGTH
            || !token.chars().all(|c| c.is_ascii_graphic())
        {
            return Err(AdminProblem::local(
                "That is not a co-admin token. It is one line of letters and digits.",
            ));
        }
        // What is saved has worked once. A token whose role does not even
        // allow looking is a token all the same.
        let server_name = match read_server(&client_for(&address, token)?).await {
            Ok(server) => server.status.instance_name,
            Err(problem) if problem.kind == AdminProblemKind::NotAllowed => None,
            Err(problem) => return Err(problem),
        };
        let mut new = HostRecord {
            id: uuid::Uuid::new_v4().to_string(),
            also_at: Vec::new(),
            address,
            server: None,
            server_name,
            token: token.to_string(),
        };
        let servers = match servers_of(&new).await {
            Ok((server, servers)) => {
                if server.is_some() {
                    new.server_name = first_name(&servers);
                }
                new.server = server;
                Some(servers)
            }
            Err(_) => None,
        };
        if looked_for != new.address {
            new.also_at.push(looked_for);
        }

        let known = self.saved_as_well(&new, servers.as_ref()).await?;
        if let Some(first) = known.first() {
            new.id = first.id.clone();
        }
        let id = new.id.clone();
        let host = new.instead_of(&known);
        self.change(|hosts| {
            match hosts.iter_mut().find(|saved| saved.id == host.id) {
                Some(saved) => *saved = host,
                None => hosts.push(host),
            }
            let double = |saved: &HostRecord| known.iter().skip(1).any(|one| one.id == saved.id);
            hosts.retain(|saved| !double(saved));
        })?;
        Ok(id)
    }

    /// The other entries that are for `host`, which has `servers`. An app from before a
    /// host was known to have several has one for each address that was entered.
    async fn saved_as_well(
        &self,
        host: &HostRecord,
        servers: Option<&HostServers>,
    ) -> Result<Vec<HostRecord>, AdminProblem> {
        let own = host.host_address();
        let mut same = Vec::new();
        for other in self.read()? {
            if other.id != host.id
                && (other.address == host.address
                    || other.host_address() == own
                    || is_server_of(&other, host, servers).await)
            {
                same.push(other);
            }
        }
        Ok(same)
    }

    /// Forgets the host and its token.
    pub fn forget(&self, id: &str) -> Result<(), AdminProblem> {
        self.change(|hosts| hosts.retain(|host| host.id != id))
    }

    /// The client that carries the token to `address`, if a server of the saved host can
    /// be there.
    pub fn client(&self, id: &str, address: &str) -> Result<AdminClient, AdminProblem> {
        let host = self.host(id)?;
        name_at(&host.host_address(), address).ok_or_else(|| not_there(address))?;
        client_for(address, &host.token)
    }

    /// The client for what is done to a whole host, if its own address is `address`.
    pub fn host_client(&self, id: &str, address: &str) -> Result<AdminClient, AdminProblem> {
        match self.server_on_host(id, address)? {
            (client, name) if name.is_empty() => Ok(client),
            _ => Err(not_there(address)),
        }
    }

    /// The client for the host's own address, and the name there of the server at
    /// `address`, which is empty for the first.
    pub fn server_on_host(
        &self,
        id: &str,
        address: &str,
    ) -> Result<(AdminClient, String), AdminProblem> {
        let host = self.host(id)?;
        let own = host.host_address();
        let name = name_at(&own, address).ok_or_else(|| not_there(address))?;
        Ok((client_for(&own, &host.token)?, name.to_string()))
    }

    fn host(&self, id: &str) -> Result<HostRecord, AdminProblem> {
        let mut hosts = self.read()?.into_iter();
        hosts
            .find(|host| host.id == id)
            .ok_or_else(|| AdminProblem::local("This host is not saved any more."))
    }

    /// The server at `address` as this player has joined it, if they have.
    pub fn joined_at(
        &self,
        config: &LerevarConfig,
        id: &str,
        address: &str,
    ) -> Result<Option<InstanceConfig>, AdminProblem> {
        let own = self.host(id)?.host_address();
        let name = name_at(&own, address).ok_or_else(|| not_there(address))?;
        let hosts = self.list(config)?;
        let mut joined = hosts
            .iter()
            .filter(|host| host.id == id)
            .flat_map(|host| &host.joined);
        let joined = joined.find(|joined| joined.server == name);
        let mut instances = config.synced_instances.iter().flatten();
        Ok(joined.and_then(|joined| {
            instances
                .find(|instance| instance.id == joined.instance_id)
                .cloned()
        }))
    }

    /// Reads the server at `address`, and keeps the first one's name for the list.
    pub async fn read_server(
        &self,
        id: &str,
        address: &str,
    ) -> Result<ManagedServer, AdminProblem> {
        let read = read_server(&self.client(id, address)?).await?;
        self.keep_name(id, address, read.status.instance_name.as_deref())?;
        Ok(read)
    }

    /// Reads which servers a saved host has. If its address turns out to be that of one
    /// of them, the host is from now on the one above. Whatever else is saved for the
    /// same host goes, with its token: this one was good just now.
    pub async fn read_servers(&self, id: &str) -> Result<HostServers, AdminProblem> {
        let asked = self.host(id)?;
        let (server, servers) = servers_of(&asked).await?;
        let mut host = HostRecord {
            server,
            ..asked.clone()
        };
        let others = self.saved_as_well(&host, Some(&servers)).await?;
        if host.server == asked.server && others.is_empty() {
            let own = host.host_address();
            self.keep_name(id, &own, first_name(&servers).as_deref())?;
            return Ok(servers);
        }
        host.server_name = first_name(&servers);
        let host = host.instead_of(&others);
        self.change(|hosts| {
            // Not if it was forgotten meanwhile, or got another token.
            let same = |saved: &&mut HostRecord| {
                saved.id == id && saved.address == asked.address && saved.token == asked.token
            };
            if let Some(saved) = hosts.iter_mut().find(same) {
                *saved = host;
                hosts.retain(|saved| !others.iter().any(|other| other.id == saved.id));
            }
        })?;
        Ok(servers)
    }

    /// Keeps what the server at `address` is called, if that is the host's first.
    fn keep_name(&self, id: &str, address: &str, name: Option<&str>) -> Result<(), AdminProblem> {
        let outdated = |host: &HostRecord| {
            host.id == id && host.host_address() == address && host.server_name.as_deref() != name
        };
        if !self.read()?.iter().any(outdated) {
            return Ok(());
        }
        self.change(|hosts| {
            if let Some(host) = hosts.iter_mut().find(|host| outdated(host)) {
                host.server_name = name.map(str::to_string);
            }
        })
    }

    fn read(&self) -> Result<Vec<HostRecord>, AdminProblem> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(AdminProblem::local(format!(
                    "Failed to read {}: {error}",
                    self.path.display()
                )))
            }
        };
        // Without serde's own words, which may quote the file.
        serde_json::from_str::<HostsFile>(&raw)
            .map(|file| file.hosts)
            .map_err(|error| {
                AdminProblem::local(format!(
                    "{} is damaged at line {}. Delete it, and add your hosts again.",
                    self.path.display(),
                    error.line()
                ))
            })
    }

    fn change<T>(&self, change: impl FnOnce(&mut Vec<HostRecord>) -> T) -> Result<T, AdminProblem> {
        let _changing = self
            .changing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut hosts = self.read()?;
        let result = change(&mut hosts);
        let contents = serde_json::to_string_pretty(&HostsFile { hosts })
            .map_err(|error| AdminProblem::local(format!("Failed to save the host: {error}")))?;
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| {
                AdminProblem::local(format!("Failed to create {}: {error}", folder.display()))
            })?;
        }
        write_private(&self.path, contents.as_bytes()).map_err(AdminProblem::local)?;
        Ok(result)
    }
}

/// The servers of `host`, and the name of the one that its address is, if it is not the
/// host's own.
async fn servers_of(host: &HostRecord) -> Result<(Option<String>, HostServers), AdminProblem> {
    let own = client_for(&host.host_address(), &host.token)?;
    let problem = match read_servers(&own).await {
        Ok(servers) => return Ok((host.server.clone(), servers)),
        Err(problem) => problem,
    };
    if host.server.is_some() || !may_be_below_the_host(&problem) {
        return Err(problem);
    }
    let (server, servers) = find_host_above(host).await.ok_or(problem)?;
    Ok((Some(server), servers))
}

/// Whether `other` was saved for one of the `servers` of `host`. If it has another
/// token, the server is asked with the host's: something else may have been put at an
/// address below the host's, and what it takes is not to be thrown away.
async fn is_server_of(
    other: &HostRecord,
    host: &HostRecord,
    servers: Option<&HostServers>,
) -> bool {
    let listed = name_at(&host.host_address(), &other.address)
        .filter(|name| servers.is_some_and(|servers| servers.find(name).is_some()));
    let Some(name) = listed else { return false };
    if other.token == host.token {
        return true;
    }
    let Ok(client) = client_for(&other.address, &host.token) else {
        return false;
    };
    let status = read_status(&client).await;
    status.is_ok_and(|status| status.server_name.as_deref() == Some(name))
}

/// The name of the server that `host.address` is, and the servers of the host above,
/// if that is so. The server has to say its name, that name has to be the last segment
/// of the address, and the host there has to take the token and list the server.
async fn find_host_above(host: &HostRecord) -> Option<(String, HostServers)> {
    let status = read_status(&client_for(&host.address, &host.token).ok()?).await;
    let name = status.ok()?.server_name?;
    let above = address_above(&host.address, &name)?;
    let servers = read_servers(&client_for(&above, &host.token).ok()?).await;
    let servers = servers.ok()?;
    servers.find(&name)?;
    Some((name, servers))
}

/// The name of the server that is at `address` on the host at `host`.
fn name_at<'a>(host: &str, address: &'a str) -> Option<&'a str> {
    let below = address.strip_prefix(host)?;
    let name = below.strip_prefix('/').unwrap_or(below);
    (server_address(host, name).ok()? == address).then_some(name)
}

fn not_there(address: &str) -> AdminProblem {
    AdminProblem::local(format!(
        "Nothing was done, since this host is not saved with {address} any more. Open it again \
         from the co-admin page."
    ))
}

fn first_name(servers: &HostServers) -> Option<String> {
    servers.find("").map(|first| first.display_name.clone())
}

fn client_for(address: &str, token: &str) -> Result<AdminClient, AdminProblem> {
    AdminClient::new(address, 0, token.to_string())
        .map(AdminClient::with_time_limits)
        .map_err(AdminProblem::local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_written_out_and_says_whether_the_token_can_be_read() {
        let of = |host: &str| AdminAddress::of(host, 25567).unwrap();
        for (typed, address, readable) in [
            ("myhost", "http://myhost:25567", true),
            ("192.168.1.5", "http://192.168.1.5:25567", true),
            ("https://MW.example.org/", "https://mw.example.org", false),
            (
                "https://example.org/lerevar/",
                "https://example.org/lerevar",
                false,
            ),
            ("http://127.0.0.1:1234", "http://127.0.0.1:1234", false),
            // The address shown is the address the token goes to.
            ("https://exämple.org", "https://xn--exmple-cua.org", false),
        ] {
            let found = of(typed);
            assert_eq!(found.address, address, "for {typed}");
            assert_eq!(found.readable_on_the_way, readable, "for {typed}");
        }
    }

    #[test]
    fn an_address_that_hides_where_it_leads_is_refused() {
        for bad in [
            "https://mw.example.org@evil.example",
            "https://user:secret@mw.example.org",
            "https://mw.example.org/?a=b",
            "https://mw.example.org/#x",
            "ftp://mw.example.org",
        ] {
            assert!(AdminAddress::of(bad, 25567).is_err(), "{bad} was taken");
        }
    }
}
