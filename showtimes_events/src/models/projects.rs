//! A collection of projects events model

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use showtimes_db::m::{EpisodeProgress, IntegrationId, Poster, Project, ProjectStatus};
use showtimes_derive::EventModel;
use showtimes_shared::ulid::Ulid;

/// A project created event
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct ProjectCreatedEvent {
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    title: String,
}

impl ProjectCreatedEvent {
    /// Create a new [`ProjectCreatedEvent`] with the given `id` and `title`.
    pub fn new(id: showtimes_shared::ulid::Ulid, title: impl Into<String>) -> Self {
        Self {
            id,
            title: title.into(),
        }
    }
}

impl From<showtimes_db::m::Project> for ProjectCreatedEvent {
    fn from(value: showtimes_db::m::Project) -> Self {
        Self {
            id: value.id,
            title: value.title,
        }
    }
}

impl From<&showtimes_db::m::Project> for ProjectCreatedEvent {
    fn from(value: &showtimes_db::m::Project) -> Self {
        Self {
            id: value.id,
            title: value.title.clone(),
        }
    }
}

/// One thing that changed in a project
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectChangedEvent {
    /// The project ID
    #[serde(with = "showtimes_shared::ulid_serializer")]
    pub project: Ulid,
    /// The server of the project
    #[serde(with = "showtimes_shared::ulid_serializer")]
    pub server: Ulid,
    /// The same for everything that changed at once, also in the projects it is shared with
    #[serde(with = "showtimes_shared::ulid_serializer")]
    pub batch: Ulid,
    /// Nobody should be told about this one, only update the data
    pub silent: bool,
    /// What changed
    #[serde(flatten)]
    pub change: ProjectChange,
}

/// What changed in a project, see [`ProjectChangedEvent`]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(missing_docs, reason = "the fields say what they are")]
pub enum ProjectChange {
    /// It has another title
    Renamed {
        old_title: String,
        new_title: String,
    },
    /// The other titles changed
    AliasesChanged {
        old_aliases: Vec<String>,
        new_aliases: Vec<String>,
    },
    /// The links to other services changed
    IntegrationsChanged {
        old_integrations: Vec<IntegrationId>,
        new_integrations: Vec<IntegrationId>,
    },
    /// It has another poster, or only another color. The old image is gone.
    PosterChanged { poster: Poster },
    /// It was paused, archived or continued
    StatusChanged {
        old_status: ProjectStatus,
        new_status: ProjectStatus,
    },
    /// There is a new role
    RoleAdded { key: String, name: String },
    /// A role is gone, together with its progress in every episode
    RoleRemoved { key: String, name: String },
    /// A role has another name
    RoleRenamed {
        key: String,
        old_name: String,
        new_name: String,
    },
    /// Someone else does a role now, or nobody
    StaffChanged {
        role: String,
        #[serde(with = "showtimes_shared::ulid_opt_serializer")]
        old_user: Option<Ulid>,
        #[serde(with = "showtimes_shared::ulid_opt_serializer")]
        new_user: Option<Ulid>,
    },
    /// There is a new episode
    EpisodeAdded {
        episode: u64,
        aired: Option<Timestamp>,
    },
    /// An episode is gone
    EpisodeRemoved { episode: u64 },
    /// An episode airs at another time
    EpisodeRescheduled {
        episode: u64,
        old_aired: Option<Timestamp>,
        new_aired: Option<Timestamp>,
    },
    /// An episode has a reason why it is late, another one, or none anymore
    EpisodeDelayChanged {
        episode: u64,
        old_reason: Option<String>,
        new_reason: Option<String>,
    },
    /// An episode has another title, or only its number again
    EpisodeRenamed {
        episode: u64,
        old_title: Option<String>,
        new_title: Option<String>,
    },
    /// A role is done with an episode, or not anymore
    EpisodeRoleChanged {
        episode: u64,
        role: String,
        finished: bool,
        /// Who has the role, that can be someone else than who marked it
        #[serde(with = "showtimes_shared::ulid_opt_serializer")]
        user: Option<Ulid>,
    },
    /// An episode is released, or not anymore
    EpisodeReleaseChanged {
        episode: u64,
        released: bool,
        /// When it aired, to know how long the release took
        aired: Option<Timestamp>,
        /// Where the release can be found
        url: Option<String>,
    },
}

impl ProjectChangedEvent {
    /// Create the event for a change of this project
    pub fn new(project: &Project, batch: Ulid, silent: bool, change: ProjectChange) -> Self {
        Self {
            project: project.id,
            server: project.creator,
            batch,
            silent,
            change,
        }
    }
}

impl ProjectChange {
    /// The episode that this is about
    pub fn episode(&self) -> Option<u64> {
        match self {
            Self::EpisodeAdded { episode, .. }
            | Self::EpisodeRemoved { episode }
            | Self::EpisodeRescheduled { episode, .. }
            | Self::EpisodeDelayChanged { episode, .. }
            | Self::EpisodeRenamed { episode, .. }
            | Self::EpisodeRoleChanged { episode, .. }
            | Self::EpisodeReleaseChanged { episode, .. } => Some(*episode),
            _ => None,
        }
    }

    /// Find everything that is different in the new version of a project.
    ///
    /// Not the poster: a new image is stored at the same place as the old one, so it looks the same.
    pub fn find_all(old: &Project, new: &Project) -> Vec<Self> {
        let mut changes = Vec::new();
        if old.title != new.title {
            changes.push(Self::Renamed {
                old_title: old.title.clone(),
                new_title: new.title.clone(),
            });
        }
        if old.aliases != new.aliases {
            changes.push(Self::AliasesChanged {
                old_aliases: old.aliases.clone(),
                new_aliases: new.aliases.clone(),
            });
        }
        if old.integrations != new.integrations {
            changes.push(Self::IntegrationsChanged {
                old_integrations: old.integrations.clone(),
                new_integrations: new.integrations.clone(),
            });
        }
        if old.status != new.status {
            changes.push(Self::StatusChanged {
                old_status: old.status,
                new_status: new.status,
            });
        }
        Self::find_roles(old, new, &mut changes);
        Self::find_episodes(old, new, &mut changes);
        changes
    }

    fn find_roles(old: &Project, new: &Project, changes: &mut Vec<Self>) {
        let find = |project: &Project, key: &str| {
            let mut roles = project.roles.iter();
            roles.find(|r| r.key() == key).map(|r| r.name().to_string())
        };
        for role in &old.roles {
            if find(new, role.key()).is_none() {
                changes.push(Self::RoleRemoved {
                    key: role.key().to_string(),
                    name: role.name().to_string(),
                });
            }
        }
        for role in &new.roles {
            let (key, name) = (role.key().to_string(), role.name().to_string());
            match find(old, role.key()) {
                None => changes.push(Self::RoleAdded { key, name }),
                Some(old_name) if old_name != name => changes.push(Self::RoleRenamed {
                    key,
                    old_name,
                    new_name: name,
                }),
                Some(_) => {}
            }
        }
        for assignee in &new.assignees {
            let old_user = find_user(old, assignee.key());
            if old_user != assignee.actor() {
                changes.push(Self::StaffChanged {
                    role: assignee.key().to_string(),
                    old_user,
                    new_user: assignee.actor(),
                });
            }
        }
    }

    fn find_episodes(old: &Project, new: &Project, changes: &mut Vec<Self>) {
        for episode in &old.progress {
            if new.find_episode(episode.number).is_none() {
                changes.push(Self::EpisodeRemoved {
                    episode: episode.number,
                });
            }
        }
        for new_episode in &new.progress {
            let episode = new_episode.number;
            let added;
            let old_episode = match old.find_episode(episode) {
                Some(old_episode) => old_episode,
                None => {
                    changes.push(Self::EpisodeAdded {
                        episode,
                        aired: new_episode.aired,
                    });
                    added = EpisodeProgress {
                        aired: new_episode.aired,
                        ..EpisodeProgress::new(episode, false)
                    };
                    &added
                }
            };

            if old_episode.aired != new_episode.aired {
                changes.push(Self::EpisodeRescheduled {
                    episode,
                    old_aired: old_episode.aired,
                    new_aired: new_episode.aired,
                });
            }
            if old_episode.delay_reason != new_episode.delay_reason {
                changes.push(Self::EpisodeDelayChanged {
                    episode,
                    old_reason: old_episode.delay_reason.clone(),
                    new_reason: new_episode.delay_reason.clone(),
                });
            }
            if old_episode.title != new_episode.title {
                changes.push(Self::EpisodeRenamed {
                    episode,
                    old_title: old_episode.title.clone(),
                    new_title: new_episode.title.clone(),
                });
            }
            for status in &new_episode.statuses {
                let mut old_statuses = old_episode.statuses.iter();
                let was_finished = old_statuses.any(|s| s.key() == status.key() && s.finished());
                if was_finished != status.finished() {
                    changes.push(Self::EpisodeRoleChanged {
                        episode,
                        role: status.key().to_string(),
                        finished: status.finished(),
                        user: find_user(new, status.key()),
                    });
                }
            }
            if old_episode.finished != new_episode.finished {
                changes.push(Self::EpisodeReleaseChanged {
                    episode,
                    released: new_episode.finished,
                    aired: new_episode.aired,
                    url: new_episode.release_url.clone(),
                });
            }
        }
    }
}

fn find_user(project: &Project, role: &str) -> Option<Ulid> {
    let mut assignees = project.assignees.iter();
    assignees.find(|a| a.key() == role)?.actor()
}

/// A project deleted event
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct ProjectDeletedEvent {
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    /// The server it was in, and the title: they cannot be looked up anymore
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    server: showtimes_shared::ulid::Ulid,
    title: String,
    /// What has to be cleaned up elsewhere, not in events from before this was added
    #[serde(default)]
    integrations: Vec<IntegrationId>,
    /// If it was in a collaboration, so that others go on with it
    #[serde(default)]
    #[event_copy]
    shared: bool,
}

impl ProjectDeletedEvent {
    /// If it was in a collaboration
    pub fn with_shared(mut self, shared: bool) -> Self {
        self.shared = shared;
        self
    }
}

impl From<&Project> for ProjectDeletedEvent {
    fn from(value: &Project) -> Self {
        Self {
            id: value.id,
            server: value.creator,
            title: value.title.clone(),
            integrations: value.integrations.clone(),
            shared: false,
        }
    }
}
