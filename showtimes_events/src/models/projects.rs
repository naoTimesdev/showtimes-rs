//! A collection of projects events model

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use showtimes_db::m::{IntegrationId, Poster, Project, ProjectProgress, ProjectStatus, Role};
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
    /// A role is gone, together with its progress in every item
    RoleRemoved {
        key: String,
        name: String,
        /// Who had it, not in events from before this was added
        #[serde(default, with = "showtimes_shared::ulid_opt_serializer")]
        user: Option<Ulid>,
    },
    /// A role has another name
    RoleRenamed {
        key: String,
        old_name: String,
        new_name: String,
    },
    /// A role has other names in some languages
    RoleTranslated {
        role: String,
        old_translations: Vec<RoleTranslation>,
        new_translations: Vec<RoleTranslation>,
    },
    /// The roles are in another order. Only has the keys that were there before and after.
    RolesReordered {
        old_order: Vec<String>,
        new_order: Vec<String>,
    },
    /// Someone else does a role now, or nobody
    StaffChanged {
        role: String,
        #[serde(with = "showtimes_shared::ulid_opt_serializer")]
        old_user: Option<Ulid>,
        #[serde(with = "showtimes_shared::ulid_opt_serializer")]
        new_user: Option<Ulid>,
    },
    /// There is a new progress item
    ProgressAdded {
        number: u64,
        scheduled_at: Option<Timestamp>,
    },
    /// A progress item is gone
    ProgressRemoved { number: u64 },
    /// A progress item is scheduled for another time
    ProgressRescheduled {
        number: u64,
        old_scheduled_at: Option<Timestamp>,
        new_scheduled_at: Option<Timestamp>,
    },
    /// A progress item has a reason why it is late, another one, or none anymore
    ProgressDelayChanged {
        number: u64,
        old_reason: Option<String>,
        new_reason: Option<String>,
    },
    /// A progress item has another title, or only its number again
    ProgressRenamed {
        number: u64,
        old_title: Option<String>,
        new_title: Option<String>,
    },
    /// A role is done with a progress item, or not anymore
    ProgressRoleChanged {
        number: u64,
        role: String,
        finished: bool,
        /// Who has the role, that can be someone else than who marked it
        #[serde(with = "showtimes_shared::ulid_opt_serializer")]
        user: Option<Ulid>,
    },
    /// Someone else does a role in this item, or again who has it in the project: that is without a user
    ProgressStaffChanged {
        number: u64,
        role: String,
        #[serde(with = "showtimes_shared::ulid_opt_serializer")]
        old_user: Option<Ulid>,
        #[serde(with = "showtimes_shared::ulid_opt_serializer")]
        new_user: Option<Ulid>,
    },
    /// A progress item is released, or not anymore
    ProgressReleaseChanged {
        number: u64,
        released: bool,
        /// When it was scheduled, to know how long the release took
        scheduled_at: Option<Timestamp>,
        /// Where the release can be found
        url: Option<String>,
    },
    /// A progress item that was released already can be found somewhere else
    ProgressLinkChanged {
        number: u64,
        old_url: Option<String>,
        new_url: Option<String>,
    },
}

/// The name of a role in another language
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs, reason = "the fields say what they are")]
pub struct RoleTranslation {
    pub locale: String,
    pub name: String,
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
    /// The progress item number that this is about
    pub fn number(&self) -> Option<u64> {
        match self {
            Self::ProgressAdded { number, .. }
            | Self::ProgressRemoved { number }
            | Self::ProgressRescheduled { number, .. }
            | Self::ProgressDelayChanged { number, .. }
            | Self::ProgressRenamed { number, .. }
            | Self::ProgressRoleChanged { number, .. }
            | Self::ProgressStaffChanged { number, .. }
            | Self::ProgressReleaseChanged { number, .. }
            | Self::ProgressLinkChanged { number, .. } => Some(*number),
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
        Self::find_progress(old, new, &mut changes);
        changes
    }

    fn find_roles(old: &Project, new: &Project, changes: &mut Vec<Self>) {
        for role in &old.roles {
            if find_role(new, role.key()).is_none() {
                changes.push(Self::RoleRemoved {
                    key: role.key().to_string(),
                    name: role.name().to_string(),
                    user: find_user(old, role.key()),
                });
            }
        }
        for role in &new.roles {
            let (key, name) = (role.key().to_string(), role.name().to_string());
            let old_role = find_role(old, role.key());
            match old_role {
                None => changes.push(Self::RoleAdded {
                    key: key.clone(),
                    name,
                }),
                Some(old_role) if old_role.name() != name => changes.push(Self::RoleRenamed {
                    key: key.clone(),
                    old_name: old_role.name().to_string(),
                    new_name: name,
                }),
                Some(_) => {}
            }
            let old_translations = old_role.map(translations).unwrap_or_default();
            let new_translations = translations(role);
            if old_translations != new_translations {
                changes.push(Self::RoleTranslated {
                    role: key,
                    old_translations,
                    new_translations,
                });
            }
        }
        let (old_order, new_order) = (role_order(old, new), role_order(new, old));
        if old_order != new_order {
            changes.push(Self::RolesReordered {
                old_order,
                new_order,
            });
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

    fn find_progress(old: &Project, new: &Project, changes: &mut Vec<Self>) {
        for item in &old.progress {
            if new.find_progress(item.number).is_none() {
                changes.push(Self::ProgressRemoved {
                    number: item.number,
                });
            }
        }
        for new_item in &new.progress {
            let number = new_item.number;
            let added;
            let old_item = match old.find_progress(number) {
                Some(old_item) => old_item,
                None => {
                    changes.push(Self::ProgressAdded {
                        number,
                        scheduled_at: new_item.scheduled_at,
                    });
                    added = ProjectProgress {
                        scheduled_at: new_item.scheduled_at,
                        ..ProjectProgress::new(number, false)
                    };
                    &added
                }
            };

            if old_item.scheduled_at != new_item.scheduled_at {
                changes.push(Self::ProgressRescheduled {
                    number,
                    old_scheduled_at: old_item.scheduled_at,
                    new_scheduled_at: new_item.scheduled_at,
                });
            }
            if old_item.delay_reason != new_item.delay_reason {
                changes.push(Self::ProgressDelayChanged {
                    number,
                    old_reason: old_item.delay_reason.clone(),
                    new_reason: new_item.delay_reason.clone(),
                });
            }
            if old_item.title != new_item.title {
                changes.push(Self::ProgressRenamed {
                    number,
                    old_title: old_item.title.clone(),
                    new_title: new_item.title.clone(),
                });
            }
            for status in &new_item.statuses {
                let mut old_statuses = old_item.statuses.iter();
                let old_status = old_statuses.find(|s| s.key() == status.key());
                let old_user = old_status.and_then(|s| s.substitute);
                if old_user != status.substitute {
                    changes.push(Self::ProgressStaffChanged {
                        number,
                        role: status.key().to_string(),
                        old_user,
                        new_user: status.substitute,
                    });
                }
                if old_status.is_some_and(|s| s.finished()) != status.finished() {
                    changes.push(Self::ProgressRoleChanged {
                        number,
                        role: status.key().to_string(),
                        finished: status.finished(),
                        user: new.who_does(status),
                    });
                }
            }
            if old_item.finished != new_item.finished {
                changes.push(Self::ProgressReleaseChanged {
                    number,
                    released: new_item.finished,
                    scheduled_at: new_item.scheduled_at,
                    url: new_item.release_url.clone(),
                });
            } else if new_item.finished && old_item.release_url != new_item.release_url {
                changes.push(Self::ProgressLinkChanged {
                    number,
                    old_url: old_item.release_url.clone(),
                    new_url: new_item.release_url.clone(),
                });
            }
        }
    }
}

fn find_role<'a>(project: &'a Project, key: &str) -> Option<&'a Role> {
    project.roles.iter().find(|r| r.key() == key)
}

fn translations(role: &Role) -> Vec<RoleTranslation> {
    let translations = role.translations().iter();
    translations
        .map(|(locale, name)| RoleTranslation {
            locale: locale.clone(),
            name: name.clone(),
        })
        .collect()
}

/// The keys in the order they are shown, only of the roles that `other` has too
fn role_order(project: &Project, other: &Project) -> Vec<String> {
    let mut roles: Vec<_> = project.roles.iter().collect();
    roles.sort();
    let keys = roles.into_iter().map(|r| r.key().to_string());
    keys.filter(|key| find_role(other, key).is_some()).collect()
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
