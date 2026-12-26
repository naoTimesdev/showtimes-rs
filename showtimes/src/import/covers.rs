//! Download the covers, the old bot only has links to them

use std::{collections::BTreeMap, time::Duration};

use color_eyre::eyre::{WrapErr, bail};
use futures_util::{StreamExt, stream};
use showtimes_db::m::ImageMetadata;
use showtimes_fs::{FsFileKind, FsPool};
use showtimes_gql_common::image::detect_format;

use super::legacy::NewProject;

/// How many covers are downloaded at the same time
const CONCURRENT: usize = 4;

/// Save the covers of all projects. One that cannot be downloaded gets the default cover.
pub async fn store(
    storage: &FsPool,
    projects: &mut [NewProject],
    notes: &mut Vec<String>,
) -> color_eyre::Result<()> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("showtimes-rs/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .build()?;

    // Servers that work on the same show have the same cover
    let mut by_url: BTreeMap<String, Vec<&mut NewProject>> = BTreeMap::new();
    for project in projects {
        let url = project.cover_url.clone();
        by_url.entry(url).or_default().push(project);
    }

    let total = by_url.len();
    let client = &client;
    let mut covers = stream::iter(by_url)
        .map(|(url, projects)| async move {
            let result = store_one(client, storage, &url, projects).await;
            (url, result)
        })
        .buffer_unordered(CONCURRENT)
        .enumerate();
    while let Some((index, (url, result))) = covers.next().await {
        if let Err(err) = result {
            notes.push(format!("No cover from {url}: {err}"));
        }
        if (index + 1) % 50 == 0 || index + 1 == total {
            println!("Covers: {} of {total}", index + 1);
        }
    }
    Ok(())
}

async fn store_one(
    client: &reqwest::Client,
    storage: &FsPool,
    url: &str,
    projects: Vec<&mut NewProject>,
) -> color_eyre::Result<()> {
    // Loaded when the first project needs it
    let mut cover = None;
    for NewProject { project, .. } in projects {
        let (key, parent) = (project.id.to_string(), project.creator.to_string());
        let mut extension = None;
        for known in ["jpg", "png", "webp"] {
            // From an import before this one, the ID stays the same
            let name = format!("cover.{known}");
            let kind = Some(FsFileKind::Images);
            if storage
                .file_exists(&key, &name, Some(&parent), kind)
                .await?
            {
                extension = Some(known);
                break;
            }
        }
        let extension = match extension {
            Some(extension) => extension,
            None => {
                if cover.is_none() {
                    cover = Some(download(client, url).await?);
                }
                let Some((bytes, extension)) = &cover else {
                    unreachable!("it was just loaded");
                };
                storage
                    .file_stream_upload(
                        &key,
                        format!("cover.{extension}"),
                        std::io::Cursor::new(bytes.clone()),
                        Some(&parent),
                        Some(FsFileKind::Images),
                    )
                    .await?;
                *extension
            }
        };
        project.poster.image = ImageMetadata::new(
            FsFileKind::Images.to_name(),
            key,
            format!("cover.{extension}"),
            extension,
            Some(parent),
        );
    }
    Ok(())
}

/// Get the biggest version of a cover, Anilist does not have all of them for every show
async fn download(
    client: &reqwest::Client,
    url: &str,
) -> color_eyre::Result<(Vec<u8>, &'static str)> {
    let large = url
        .replace("/small/", "/large/")
        .replace("/medium/", "/large/");
    let mut urls = vec![large.clone()];
    if large.contains("/large/") {
        urls.push(large.replace("/large/", "/medium/"));
        urls.push(large.replace("/large/", "/small/"));
    }

    let mut last = None;
    for url in urls {
        let response = client.get(&url).send().await.wrap_err("No answer")?;
        if !response.status().is_success() {
            last = Some(response.status());
            continue;
        }
        let bytes = response.bytes().await?.to_vec();
        let Some(format) = detect_format(&bytes) else {
            bail!("This is not an image");
        };
        return Ok((bytes, format.as_extension()));
    }
    bail!("The site says {}", last.unwrap_or_default());
}
