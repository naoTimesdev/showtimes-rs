//! The servers, projects and people of the old bot, from a `mongodump`

use std::{
    collections::{BTreeMap, HashMap, HashSet, btree_map::Entry},
    path::Path,
};

use color_eyre::eyre::{WrapErr, bail, eyre};
use jiff::{Timestamp, ToSpan};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use showtimes_db::{
    collabs,
    m::{
        DiscordUser, IntegrationId, IntegrationType, Poster, Project, ProjectKind, ProjectProgress,
        ProjectType, Role, RoleAssignee, RoleStatus, Server, ServerCollaborationInvite,
        ServerCollaborationInviteSource, ServerCollaborationInviteTarget, ServerCollaborationSync,
        ServerCollaborationSyncTarget, ServerUser, User, UserKind, UserPrivilege,
    },
    projects, servers,
    sqlx::{self, PgConnection},
    users,
};
use showtimes_shared::{ulid::Ulid, ulid_to_uuid};

use super::{Count, Id, bson, discord_time, is_discord_id, or_default, stable_id};

pub const COLLECTIONS: [&str; 3] = ["showtimesdatas", "showtimesadmin", "showtimesuilogin"];

/// The collections of the old database
pub struct Dump {
    servers: Vec<OldServer>,
    admins: Vec<OldAdmin>,
    logins: Vec<OldLogin>,
}

#[derive(Deserialize)]
struct OldServer {
    _id: String,
    id: Id,
    name: Option<String>,
    fsdb_id: Option<Id>,
    #[serde(default, deserialize_with = "or_default")]
    serverowner: Vec<Id>,
    announce_channel: Option<Id>,
    #[serde(default, deserialize_with = "or_default")]
    anime: Vec<OldProject>,
    #[serde(default, deserialize_with = "or_default")]
    konfirmasi: Vec<OldInvite>,
}

impl OldServer {
    fn is_empty(&self) -> bool {
        self.anime.is_empty() && self.konfirmasi.is_empty()
    }
}

/// Someone who asks this server to work together
#[derive(Deserialize)]
struct OldInvite {
    server_id: Id,
    anime_id: Id,
}

#[derive(Deserialize)]
struct OldProject {
    id: Id,
    mal_id: Option<Id>,
    title: String,
    role_id: Option<Id>,
    #[serde(default, deserialize_with = "or_default")]
    assignments: OldAssignments,
    #[serde(default, deserialize_with = "or_default")]
    status: Vec<OldEpisode>,
    poster_data: OldPoster,
    fsdb_data: Option<OldFansubDb>,
    #[serde(default, deserialize_with = "or_default")]
    aliases: Vec<String>,
    #[serde(default, deserialize_with = "or_default")]
    kolaborasi: Vec<Id>,
    last_update: f64,
}

#[derive(Deserialize)]
struct OldPoster {
    url: String,
    color: Option<f64>,
}

#[derive(Deserialize)]
struct OldFansubDb {
    id: Option<Id>,
    ani_id: Option<Id>,
}

#[derive(Default, Deserialize)]
struct OldAssignments {
    #[serde(default, deserialize_with = "or_default")]
    custom: Vec<OldCustomRole>,
    /// TL, TLC, ENC and so on
    #[serde(flatten)]
    main: HashMap<String, Option<OldPerson>>,
}

#[derive(Deserialize)]
struct OldCustomRole {
    key: String,
    name: String,
    person: Option<OldPerson>,
}

#[derive(Deserialize)]
struct OldPerson {
    id: Option<Id>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct OldEpisode {
    episode: u64,
    #[serde(default, deserialize_with = "or_default")]
    is_done: bool,
    #[serde(default, deserialize_with = "or_default")]
    progress: OldProgress,
    airtime: Option<f64>,
    delay_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct OldProgress {
    #[serde(default, deserialize_with = "or_default")]
    custom: Vec<OldCustomProgress>,
    #[serde(flatten)]
    main: HashMap<String, Option<bool>>,
}

#[derive(Deserialize)]
struct OldCustomProgress {
    key: String,
    #[serde(default, deserialize_with = "or_default")]
    done: bool,
}

#[derive(Deserialize)]
struct OldAdmin {
    id: Id,
}

/// An account of the old UI. The passwords are left out: they are plain text, and belong to a
/// server instead of a person.
#[derive(Deserialize)]
struct OldLogin {
    privilege: String,
    discord_meta: Option<OldDiscord>,
}

/// The tokens are left out too: they still work in production
#[derive(Deserialize)]
struct OldDiscord {
    id: Id,
    name: String,
}

/// A project that still needs its cover
pub struct NewProject {
    pub project: Project,
    pub cover_url: String,
}

/// Everything to write into PostgreSQL
pub struct Data {
    users: Vec<User>,
    servers: Vec<Server>,
    pub projects: Vec<NewProject>,
    syncs: Vec<ServerCollaborationSync>,
    invites: Vec<ServerCollaborationInvite>,
    /// What was found and what was left out, `imported` is filled after saving
    pub counts: Vec<Count>,
}

/// Convert a collection, with an error for every document that is not understood
fn parse_collection<T: DeserializeOwned>(
    name: &str,
    documents: Vec<Value>,
) -> color_eyre::Result<Vec<T>> {
    let (mut parsed, mut errors) = (Vec::new(), Vec::new());
    for document in documents {
        let id = document.get("id").cloned().unwrap_or(Value::Null);
        match serde_json::from_value(document) {
            Ok(document) => parsed.push(document),
            Err(err) => errors.push(format!("{name} {id}: {err}")),
        }
    }
    if !errors.is_empty() {
        bail!("Some documents cannot be read:\n{}", errors.join("\n"));
    }
    Ok(parsed)
}

impl Dump {
    /// Read the folder of a database, or one database of an archive
    pub fn read(path: &Path, database: Option<&str>) -> color_eyre::Result<Self> {
        let read_file = |path: &Path| {
            std::fs::read(path).wrap_err_with(|| format!("Cannot read {}", path.display()))
        };
        let mut archive = match (path.is_file(), database) {
            (true, Some(database)) => Some(bson::read_archive(
                &read_file(path)?,
                database,
                &COLLECTIONS,
            )?),
            (false, None) => None,
            (true, None) => bail!("An archive can have many databases, give the name of one too"),
            (false, Some(_)) => bail!("The name of a database is only for archives"),
        };
        let mut read = |name: &str| match &mut archive {
            Some(archive) => archive
                .remove(name)
                .ok_or_else(|| eyre!("There is no {name} in that database")),
            None => {
                let bytes = read_file(&path.join(format!("{name}.bson")))?;
                bson::read_documents(&bytes).wrap_err_with(|| name.to_string())
            }
        };

        let [servers, admins, logins] = COLLECTIONS;
        let mut servers: Vec<OldServer> = parse_collection(servers, read(servers)?)?;
        // If one is there twice, the empty one is left out
        servers.sort_by_key(OldServer::is_empty);
        Ok(Self {
            servers,
            admins: parse_collection(admins, read(admins)?)?,
            logins: parse_collection(logins, read(logins)?)?,
        })
    }
}

/// The people, found by Discord ID
#[derive(Default)]
struct People {
    names: HashMap<String, String>,
    users: BTreeMap<String, User>,
}

impl People {
    /// Remember a name, the first one wins
    fn name(&mut self, id: &str, name: &str) {
        // The old format: name#1234
        let name = match name.rsplit_once('#') {
            Some((name, number)) if number.len() == 4 && number.parse::<u16>().is_ok() => name,
            _ => name,
        };
        if !name.is_empty() {
            self.names
                .entry(id.to_string())
                .or_insert_with(|| name.to_string());
        }
    }

    /// Everyone is a placeholder: the account becomes theirs when they log in with Discord, or
    /// is merged into the one they register
    fn user(&mut self, id: &Id) -> Option<&mut User> {
        if !is_discord_id(&id.0) {
            return None;
        }
        Some(self.users.entry(id.0.clone()).or_insert_with(|| {
            let name = self.names.get(&id.0).unwrap_or(&id.0);
            let discord = DiscordUser::new(id.0.clone(), name.clone());
            User {
                id: stable_id("user", &id.0, discord_time(&id.0)),
                registered: false,
                ..User::new(name.clone(), Some(discord))
            }
        }))
    }
}

/// When a document was created, that is the start of its ObjectId
fn created_at(object_id: &str) -> color_eyre::Result<Timestamp> {
    let seconds = object_id.get(..8).ok_or_else(|| eyre!("Wrong _id"))?;
    Ok(Timestamp::from_second(i64::from_str_radix(seconds, 16)?)?)
}

/// Turn the old data into the new models.
///
/// `notes` gets everything that a person should look at.
pub fn convert(dump: &Dump, notes: &mut Vec<String>) -> color_eyre::Result<Data> {
    let mut people = People::default();
    for discord in dump.logins.iter().filter_map(|l| l.discord_meta.as_ref()) {
        people.name(&discord.id.0, &discord.name);
    }
    for project in dump.servers.iter().flat_map(|server| &server.anime) {
        let main = project.assignments.main.values().flatten();
        let custom = project.assignments.custom.iter();
        for person in main.chain(custom.filter_map(|role| role.person.as_ref())) {
            if let (Some(id), Some(name)) = (&person.id, &person.name) {
                people.name(&id.0, name);
            }
        }
    }

    for login in &dump.logins {
        let Some(discord) = &login.discord_meta else {
            continue;
        };
        let Some(user) = people.user(&discord.id) else {
            continue;
        };
        if matches!(login.privilege.as_str(), "owner" | "admin") {
            user.kind = UserKind::Admin;
            notes.push(format!("{} ({}) is an admin", user.username, discord.id.0));
        }
    }
    let old_passwords = dump.logins.iter().filter(|l| l.discord_meta.is_none());
    match old_passwords.count() {
        0 => {}
        count => notes.push(format!(
            "{count} logins with a server password are left out, these people log in with Discord"
        )),
    }
    for admin in &dump.admins {
        people.user(&admin.id);
    }

    let mut counts = Counts::default();
    let mut new_servers = Vec::new();
    let mut new_projects = Vec::new();
    // By the ID of the old server and project
    let mut ids: HashMap<(&str, &str), ServerCollaborationSyncTarget> = HashMap::new();
    let mut server_ids: HashMap<&str, Ulid> = HashMap::new();
    for old in &dump.servers {
        counts.servers.0 += 1;
        if server_ids.contains_key(old.id.0.as_str()) && old.is_empty() {
            counts.servers.1 += 1;
            let id = &old.id.0;
            notes.push(format!(
                "Server {id} is there twice, an empty one is left out"
            ));
            continue;
        }
        let server = convert_server(old, &mut people, &mut counts, notes)
            .wrap_err_with(|| format!("Server {}", old.id.0))?;
        if server_ids.insert(&old.id.0, server.id).is_some() {
            bail!("Server {} is there twice", old.id.0);
        }

        for (index, old_project) in old.anime.iter().enumerate() {
            let name = format!("{} / {}", server.name, old_project.title);
            // In the order that they were added in
            let added = server.created + i64::try_from(index)?.milliseconds();
            let project = convert_project(
                old_project,
                &server,
                stable_id(
                    "project",
                    &format!("{}/{}", old.id.0, old_project.id.0),
                    added,
                ),
                &mut Context {
                    name: &name,
                    people: &mut people,
                    counts: &mut counts,
                    notes: &mut *notes,
                },
            )
            .wrap_err_with(|| name.clone())?;
            let target = ServerCollaborationSyncTarget::from(&project);
            if ids.insert((&old.id.0, &old_project.id.0), target).is_some() {
                bail!("{name} is there twice");
            }
            new_projects.push(NewProject {
                project,
                cover_url: old_project.poster_data.url.clone(),
            });
        }
        new_servers.push(server);
    }

    let syncs = convert_syncs(dump, &ids, &mut counts, notes);
    let invites = convert_invites(dump, &ids, &server_ids, &mut counts, notes);

    if counts.assignees.1 > 0 {
        notes.push(format!(
            "{} roles have an ID that is not from Discord, like 0 or 123, and are empty now",
            counts.assignees.1
        ));
    }

    let users: Vec<User> = people.users.into_values().collect();
    let count = |what, table, (found, skipped)| Count {
        what,
        table,
        found,
        skipped,
        imported: 0,
    };
    Ok(Data {
        counts: vec![
            count("People", "users", (users.len(), 0)),
            count("Servers", "servers", counts.servers),
            count("Server members", "server_members", counts.members),
            count("Projects", "projects", (new_projects.len(), 0)),
            count("Progress items", "project_progress", counts.episodes),
            count(
                "People on roles",
                "project_roles WHERE assignee_id IS NOT NULL",
                counts.assignees,
            ),
            count(
                "Projects in collaborations",
                "collab_sync_projects",
                counts.collabs,
            ),
            count("Collaboration requests", "collab_invites", counts.invites),
        ],
        users,
        servers: new_servers,
        projects: new_projects,
        syncs,
        invites,
    })
}

/// How many there are, and how many of them are left out
#[derive(Default)]
struct Counts {
    servers: (usize, usize),
    members: (usize, usize),
    episodes: (usize, usize),
    assignees: (usize, usize),
    collabs: (usize, usize),
    invites: (usize, usize),
}

/// What is needed to convert a project
struct Context<'a> {
    name: &'a str,
    people: &'a mut People,
    counts: &'a mut Counts,
    notes: &'a mut Vec<String>,
}

fn convert_server(
    old: &OldServer,
    people: &mut People,
    counts: &mut Counts,
    notes: &mut Vec<String>,
) -> color_eyre::Result<Server> {
    let name = match &old.name {
        Some(name) if !name.is_empty() => name.clone(),
        _ => format!("Server {}", old.id.0),
    };

    let mut members: Vec<ServerUser> = Vec::new();
    for owner in &old.serverowner {
        counts.members.0 += 1;
        // The first one is the owner
        let privilege = match members.len() {
            0 => UserPrivilege::Owner,
            _ => UserPrivilege::Admin,
        };
        match people.user(owner) {
            Some(user) if members.iter().all(|member| member.id != user.id) => {
                members.push(ServerUser::new(user.id, privilege));
            }
            found => {
                counts.members.1 += 1;
                let reason = match found {
                    Some(_) => "is there twice",
                    None => "is left out, that is not a Discord ID",
                };
                notes.push(format!("{name}: member {:?} {reason}", owner.0));
            }
        }
    }
    if members.is_empty() {
        notes.push(format!("{name} has no owner, only admins can manage it"));
    }

    let mut integrations = vec![IntegrationId::new(&old.id.0, IntegrationType::DiscordGuild)];
    if let Some(channel) = old
        .announce_channel
        .as_ref()
        .filter(|c| is_discord_id(&c.0))
    {
        integrations.push(IntegrationId::new(
            &channel.0,
            IntegrationType::DiscordChannel,
        ));
    }
    if let Some(id) = &old.fsdb_id {
        integrations.push(IntegrationId::new(&id.0, IntegrationType::FansubDB));
    }

    let created = created_at(&old._id)?;
    Ok(Server {
        id: stable_id("server", &old.id.0, created),
        created,
        avatar: Some(super::default_image("server")),
        ..Server::new(name, members).with_integrations(integrations)
    })
}

fn convert_project(
    old: &OldProject,
    server: &Server,
    id: Ulid,
    context: &mut Context<'_>,
) -> color_eyre::Result<Project> {
    let Context {
        name,
        people,
        counts,
        notes,
    } = context;

    // The roles with the key they had
    let mut roles: Vec<(&str, Role)> = Vec::new();
    let defaults = ProjectKind::Shows.default_roles();
    roles.extend(defaults.iter().map(|role| (role.key(), role.clone())));
    let mut assignees = Vec::new();
    let mut assign = |role: &Role, person: Option<&OldPerson>| -> color_eyre::Result<()> {
        let mut actor = None;
        if let Some(person) = person {
            if let Some(id) = person.id.as_ref().filter(|id| !id.0.is_empty()) {
                counts.assignees.0 += 1;
                actor = people.user(id).map(|user| user.id);
                counts.assignees.1 += usize::from(actor.is_none());
            }
            // Without a name it was nobody, that is often written as 0 or 123
            let person = person.name.as_deref().filter(|name| !name.is_empty());
            if let (None, Some(person)) = (actor, person) {
                notes.push(format!(
                    "{name}: {} is left empty, there is no Discord ID for {person:?}",
                    role.key()
                ));
            }
        }
        assignees.push(RoleAssignee::new(role.key(), actor)?);
        Ok(())
    };
    for role in &defaults {
        let person = old.assignments.main.get(role.key());
        assign(role, person.and_then(|person| person.as_ref()))?;
    }
    for custom in &old.assignments.custom {
        let key = custom.key.to_ascii_uppercase();
        if roles.iter().any(|(_, role)| role.key() == key) {
            bail!("The role {key} is there twice");
        }
        let order = i32::try_from(roles.len())?;
        let role = Role::new(key, custom.name.clone())?.with_order(order);
        assign(&role, custom.person.as_ref())?;
        roles.push((&custom.key, role));
    }

    let mut progress = BTreeMap::new();
    for episode in &old.status {
        counts.episodes.0 += 1;
        let mut new = ProjectProgress::new(episode.episode, episode.is_done);
        for (old_key, role) in &roles {
            let custom = &episode.progress.custom;
            let finished = match episode.progress.main.get(*old_key) {
                Some(finished) => finished.unwrap_or_default(),
                None => custom
                    .iter()
                    .any(|status| status.key.eq_ignore_ascii_case(old_key) && status.done),
            };
            new.statuses.push(RoleStatus::new(role.key(), finished)?);
        }
        // Anilist has no time for some episodes, which is saved as 0
        let scheduled_at = episode.airtime.filter(|time| *time > 0.0);
        new.scheduled_at = scheduled_at.and_then(|time| Timestamp::from_second(time as i64).ok());
        new.delay_reason = episode.delay_reason.clone().filter(|r| !r.is_empty());
        if let Entry::Vacant(entry) = progress.entry(episode.episode) {
            entry.insert(new);
        } else {
            // Like the old bot does it
            counts.episodes.1 += 1;
            notes.push(format!(
                "{name}: episode {} is there twice, the first one is used",
                episode.episode
            ));
        }
    }

    let mut integrations = Vec::new();
    let mut integrate = |id: &Option<Id>, kind| {
        if let Some(id) = id.as_ref().filter(|id| !id.0.is_empty()) {
            integrations.push(IntegrationId::new(&id.0, kind));
        }
    };
    if old.id.0.parse::<u64>().is_ok() {
        integrate(&Some(old.id.clone()), IntegrationType::ProviderAnilist);
    } else {
        notes.push(format!("{name}: {:?} is not an Anilist ID", old.id.0));
    }
    integrate(&old.mal_id, IntegrationType::ProviderAnilistMal);
    if old.role_id.as_ref().is_some_and(|id| is_discord_id(&id.0)) {
        integrate(&old.role_id, IntegrationType::DiscordRole);
    }
    if let Some(fansubdb) = &old.fsdb_data {
        integrate(&fansubdb.id, IntegrationType::FansubDBProject);
        integrate(&fansubdb.ani_id, IntegrationType::FansubDBShows);
    }

    // Nobody wrote down when a project was added
    let updated = Timestamp::from_second(old.last_update as i64)?;
    // A guess, the old data does not say it
    let kind = match progress.len() {
        0 | 1 => ProjectType::Movies,
        _ => ProjectType::Series,
    };
    Ok(Project {
        id,
        poster: Poster {
            image: super::default_image("project"),
            color: old.poster_data.color.map(|color| color as u32),
        },
        roles: roles.into_iter().map(|(_, role)| role).collect(),
        assignees,
        progress: progress.into_values().collect(),
        aliases: old.aliases.clone(),
        integrations,
        created: updated - 24.hours(),
        updated,
        ..Project::new(old.title.clone(), kind, server.id)?
    })
}

/// Every project has a list of the servers it is shared with. Only pairs that have each other in
/// the list are real, the others were left behind.
fn convert_syncs(
    dump: &Dump,
    ids: &HashMap<(&str, &str), ServerCollaborationSyncTarget>,
    counts: &mut Counts,
    notes: &mut Vec<String>,
) -> Vec<ServerCollaborationSync> {
    let mut links: BTreeMap<(&str, &str), Vec<&str>> = BTreeMap::new();
    for server in &dump.servers {
        for project in &server.anime {
            let others = project.kolaborasi.iter().map(|id| id.0.as_str());
            let others: Vec<_> = others.filter(|id| *id != server.id.0).collect();
            if !others.is_empty() {
                links.insert((&project.id.0, &server.id.0), others);
            }
        }
    }
    counts.collabs.0 = links.len();
    let is_shared = |project: &str, server: &str, other: &str| {
        let back = links.get(&(project, other));
        back.is_some_and(|back| back.contains(&server))
    };
    for ((project, server), others) in &links {
        for other in others.iter().filter(|o| !is_shared(project, server, o)) {
            notes.push(format!(
                "Project {project} of server {server} is not shared with server {other} anymore, \
                 which does not share it back"
            ));
        }
    }

    let mut syncs = Vec::new();
    let mut done = HashSet::new();
    for (project, first) in links.keys() {
        let mut group = Vec::new();
        let mut open = vec![*first];
        while let Some(server) = open.pop() {
            if !done.insert((*project, server)) {
                continue;
            }
            group.push(ids[&(server, *project)]);
            let others = links[&(*project, server)].iter();
            open.extend(others.filter(|other| is_shared(project, server, other)));
        }
        match group.len() {
            0 => {}
            1 => counts.collabs.1 += 1,
            _ => syncs.push(ServerCollaborationSync::new(group)),
        }
    }
    syncs
}

fn convert_invites(
    dump: &Dump,
    ids: &HashMap<(&str, &str), ServerCollaborationSyncTarget>,
    server_ids: &HashMap<&str, Ulid>,
    counts: &mut Counts,
    notes: &mut Vec<String>,
) -> Vec<ServerCollaborationInvite> {
    let mut invites = Vec::new();
    for server in &dump.servers {
        for old in &server.konfirmasi {
            counts.invites.0 += 1;
            let Some(source) = ids.get(&(old.server_id.0.as_str(), old.anime_id.0.as_str())) else {
                counts.invites.1 += 1;
                notes.push(format!(
                    "The request of server {} to server {} is for project {}, which is gone",
                    old.server_id.0, server.id.0, old.anime_id.0
                ));
                continue;
            };
            let target = ids.get(&(server.id.0.as_str(), old.anime_id.0.as_str()));
            invites.push(ServerCollaborationInvite::new(
                ServerCollaborationInviteSource::new(source.server, source.project),
                ServerCollaborationInviteTarget {
                    server: server_ids[server.id.0.as_str()],
                    project: target.map(|target| target.project),
                },
            ));
        }
    }
    invites
}

/// Write everything
pub async fn save(db: &mut PgConnection, data: &mut Data) -> color_eyre::Result<()> {
    for user in &mut data.users {
        users::save(db, user).await?;
    }
    for server in &mut data.servers {
        servers::save(db, server).await?;
    }
    for NewProject { project, .. } in &mut data.projects {
        // Saving sets this to now, but the last update decides which ones are shown first
        let updated = project.updated;
        projects::save(db, project)
            .await
            .wrap_err_with(|| project.title.clone())?;
        sqlx::query("UPDATE projects SET updated = to_timestamp($2) WHERE id = $1")
            .bind(ulid_to_uuid(project.id))
            .bind(updated.as_second() as f64)
            .execute(&mut *db)
            .await?;
    }
    for sync in &mut data.syncs {
        collabs::save_sync(db, sync).await?;
    }
    for invite in &data.invites {
        collabs::insert_invite(&mut *db, invite).await?;
    }
    Ok(())
}
