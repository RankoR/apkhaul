use std::ops::Range;

use reqwest::header::{ACCEPT_ENCODING, RANGE};
use reqwest::{Method, StatusCode};

use super::abis::is_resource_split;
use super::zip::{End, Entry, MAX_TAIL, STORED};
use super::{ANDROID_MANIFEST, Abis, in_entry, nested_apk, not_an_apk};
use crate::http::{ContentRange, Failure, HttpClient, Retries, request_failed};
use crate::model::{Abi, ArtifactKind, DownloadArtifact, DownloadUrl, PackageId};
use crate::{Error, Result};

/// Most APKs of a package that are looked into. Each one takes one to four requests.
const MAX_NESTED: usize = 16;

/// Finds out which ABIs an APK or XAPK supports without downloading it.
///
/// Only the lists of files in the archives are requested. In an XAPK, the splits for single ABIs
/// (`config.arm64_v8a.apk`) hold all native code, so the other APKs are looked into only if there
/// are no such splits.
///
/// The result is what the server says; nothing verifies it. It is `None` if the ABIs can't be found
/// out this way:
///
/// - the server doesn't support range requests, or the size of the file changes between them
/// - the APKs in an XAPK that may have native code are compressed or too many, or there are none
///
/// # Errors
///
/// - [`Error::Parse`] if the file is malformed, or neither an APK nor an XAPK
/// - [`Error::Unsupported`] if it has native code only for an unknown ABI
/// - what [`HttpClient::fetch`] returns if the request fails
pub async fn remote_abis(client: &HttpClient, url: &DownloadUrl) -> Result<Option<Abis>> {
    let Some((file, tail)) = RemoteFile::open(client, url).await? else {
        return Ok(None);
    };
    let Some((end, entries)) = file.archive(0..file.size, Some(tail)).await? else {
        return Ok(None);
    };
    if entries.iter().any(|entry| entry.name == ANDROID_MANIFEST) {
        return Abis::of_libraries(&entries).map(Some);
    }

    let apks = entries
        .iter()
        .filter_map(|entry| Some((nested_apk(&entry.name)?, entry)));
    let apks: Vec<_> = apks.collect();
    if apks.is_empty() {
        return Err(Error::Parse("neither an APK nor an XAPK".into()));
    }
    let mut abis = Abis::of_splits(apks.iter().map(|(name, _)| *name));
    if !abis.is_empty() {
        return Ok(Some(abis));
    }
    let with_code = apks.iter().filter(|(name, _)| !is_resource_split(name));
    let with_code: Vec<_> = with_code.map(|(_, entry)| *entry).collect();
    let can_be_read = with_code.iter().all(|entry| entry.method == STORED);
    if with_code.is_empty() || with_code.len() > MAX_NESTED || !can_be_read {
        return Ok(None);
    }
    for entry in with_code {
        let nested = file.nested(entry, &end).await;
        let Some(found) = nested.map_err(|error| in_entry(&entry.name, error))? else {
            return Ok(None);
        };
        abis.extend(found);
    }
    Ok(Some(abis))
}

/// Makes sure that the only build a store has for a query runs on one of the requested ABIs, for a
/// store that doesn't say which ones it supports. Returns them, or an empty list if the query accepts
/// any, because then there is no need for a request.
///
/// # Errors
///
/// - [`Error::ArchNotAvailable`] if it runs on none of them
/// - [`Error::Unsupported`] if its ABIs can't be found out
/// - what [`remote_abis`] returns if it fails
pub(crate) async fn matching_abis(
    client: &HttpClient,
    app_id: &PackageId,
    requested: &[Abi],
    url: &DownloadUrl,
) -> Result<Vec<Abi>> {
    if requested.is_empty() {
        return Ok(Vec::new());
    }
    let Some(abis) = remote_abis(client, url).await? else {
        return Err(Error::Unsupported(format!(
            "finding out the ABIs of {app_id} before the download"
        )));
    };
    if !requested.iter().any(|abi| abis.supports(*abi)) {
        return Err(Error::ArchNotAvailable {
            package: app_id.clone(),
            requested: requested.to_vec(),
        });
    }
    Ok(abis.into())
}

/// Finds out which ABIs a release supports whose files are single files on a server. The name of each
/// split APK has to be the one that the store gave it. The result is empty if it can't be found out.
///
/// This works like [`remote_abis`] for an XAPK: the splits for single ABIs hold all native code, so
/// the APKs are looked into only if there are no such splits.
pub(crate) async fn remote_abis_of_artifacts(
    client: &HttpClient,
    artifacts: &[DownloadArtifact],
) -> Result<Vec<Abi>> {
    let apks: Vec<_> = artifacts
        .iter()
        .filter(|file| matches!(file.kind, ArtifactKind::Apk | ArtifactKind::SplitApk))
        .map(|file| (file.name.as_deref().unwrap_or_default(), &file.url))
        .collect();
    let mut abis = Abis::of_splits(apks.iter().map(|(name, _)| *name));
    if !abis.is_empty() {
        return Ok(abis.into());
    }
    let with_code: Vec<_> = apks
        .iter()
        .filter(|(name, _)| !is_resource_split(name))
        .collect();
    if with_code.is_empty() || with_code.len() > MAX_NESTED {
        return Ok(Vec::new());
    }
    for (_, url) in with_code {
        let Some(found) = remote_abis(client, url).await? else {
            return Ok(Vec::new());
        };
        abis.extend(found);
    }
    Ok(abis.into())
}

/// What a server makes of a request for a part of a file.
enum Answer {
    /// Size of the file, and the part.
    Part(u64, Vec<u8>),
    /// It refuses the range.
    Refused,
    /// It sends anything else than such a part.
    Other,
}

/// A file on a server that supports range requests.
struct RemoteFile<'a> {
    client: &'a HttpClient,
    url: &'a DownloadUrl,
    size: u64,
}

impl<'a> RemoteFile<'a> {
    /// Requests the end of the file, which also tells the size.
    async fn open(client: &'a HttpClient, url: &'a DownloadUrl) -> Result<Option<(Self, Vec<u8>)>> {
        let is_tail = |range: ContentRange| {
            range.start == range.total.saturating_sub(MAX_TAIL) && range.last == range.total - 1
        };
        let tail = request(client, url, &format!("bytes=-{MAX_TAIL}"), is_tail).await?;
        match tail {
            Answer::Part(size, tail) => return Ok(Some((Self { client, url, size }, tail))),
            Answer::Other => return Ok(None),
            // Google's servers refuse every range without a start.
            Answer::Refused => {}
        }
        let is_first = |range: ContentRange| (range.start, range.last) == (0, 0);
        let Answer::Part(size, _) = request(client, url, "bytes=0-0", is_first).await? else {
            return Ok(None);
        };
        let file = Self { client, url, size };
        let tail = file.read(size.saturating_sub(MAX_TAIL)..size).await?;
        Ok(tail.map(|tail| (file, tail)))
    }

    async fn read(&self, range: Range<u64>) -> Result<Option<Vec<u8>>> {
        if range.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let wanted = ContentRange {
            start: range.start,
            last: range.end - 1,
            total: self.size,
        };
        let header = format!("bytes={}-{}", wanted.start, wanted.last);
        match request(self.client, self.url, &header, |range| range == wanted).await? {
            Answer::Part(_, data) => Ok(Some(data)),
            Answer::Refused | Answer::Other => Ok(None),
        }
    }

    /// Reads which files are in the archive that this part of the file is. The end of the archive
    /// may be known already.
    async fn archive(
        &self,
        part: Range<u64>,
        tail: Option<Vec<u8>>,
    ) -> Result<Option<(End, Vec<Entry>)>> {
        let size = part.end - part.start;
        let tail_start = size.saturating_sub(MAX_TAIL);
        let tail = match tail {
            Some(tail) => tail,
            None => match self.read(part.start + tail_start..part.end).await? {
                Some(tail) => tail,
                None => return Ok(None),
            },
        };
        let end = End::find(&tail, size)?;

        // The directory may begin before the tail.
        let Range { start, end: stop } = end.directory;
        let missing = part.start + start.min(tail_start)..part.start + stop.min(tail_start);
        let Some(mut directory) = self.read(missing).await? else {
            return Ok(None);
        };
        // It ends within the archive, so these offsets are within the tail.
        let in_tail = |offset: u64| offset.saturating_sub(tail_start) as usize;
        directory.extend_from_slice(&tail[in_tail(start)..in_tail(stop)]);
        let entries = end.entries(&directory)?;
        Ok(Some((end, entries)))
    }

    /// ABIs of an uncompressed APK in an XAPK.
    async fn nested(&self, entry: &Entry, xapk: &End) -> Result<Option<Abis>> {
        let Some(header) = self.read(entry.header(xapk)?).await? else {
            return Ok(None);
        };
        let Some((_, entries)) = self.archive(entry.data(&header, xapk)?, None).await? else {
            return Ok(None);
        };
        if !entries.iter().any(|entry| entry.name == ANDROID_MANIFEST) {
            return Err(not_an_apk());
        }
        Abis::of_libraries(&entries).map(Some)
    }
}

/// Reads the first bytes of a remote file and how large it is. `None` means that the server doesn't send
/// them alone.
pub(crate) async fn remote_start(
    client: &HttpClient,
    url: &DownloadUrl,
    len: u64,
) -> Result<Option<(Vec<u8>, u64)>> {
    let last = len.saturating_sub(1);
    let is_start = |range: ContentRange| (range.start, range.last) == (0, last);
    let answer = request(client, url, &format!("bytes=0-{last}"), is_start).await?;
    Ok(match answer {
        Answer::Part(size, start) => Some((start, size)),
        Answer::Refused | Answer::Other => None,
    })
}

async fn request(
    client: &HttpClient,
    url: &DownloadUrl,
    range: &str,
    is_wanted: impl Fn(ContentRange) -> bool,
) -> Result<Answer> {
    let mut retries = Retries::new(client.retry_policy());
    loop {
        match try_request(client, url, range, &is_wanted).await {
            Ok(answer) => {
                if !matches!(answer, Answer::Part(..)) {
                    tracing::debug!(
                        range,
                        "the server didn't send the requested range of the same file"
                    );
                }
                return Ok(answer);
            }
            Err(failure) => retries.wait_after(failure).await?,
        }
    }
}

async fn try_request(
    client: &HttpClient,
    url: &DownloadUrl,
    range: &str,
    is_wanted: impl Fn(ContentRange) -> bool,
) -> Result<Answer, Failure> {
    // Compression would make ranges meaningless.
    let request = client
        .request(Method::GET, url.expose().clone())
        .header(ACCEPT_ENCODING, "identity")
        .header(RANGE, range)
        .build()
        .map_err(request_failed)?;
    let mut response = match client.send(request).await {
        Err(failure) if failure.is_range_not_satisfiable() => return Ok(Answer::Refused),
        response => response?,
    };
    match response.status() {
        StatusCode::PARTIAL_CONTENT if response.check_not_compressed().is_ok() => {}
        // The body of the latter is the whole file, which must not be read.
        StatusCode::PARTIAL_CONTENT | StatusCode::OK => return Ok(Answer::Other),
        _ => return Err(response.unexpected("sent no file").into()),
    }
    let Some(range) = response.content_range().filter(|range| is_wanted(*range)) else {
        return Ok(Answer::Other);
    };
    let len = range.last - range.start + 1;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        data.extend_from_slice(chunk.as_ref());
        if data.len() as u64 > len {
            return Ok(Answer::Other);
        }
    }
    if data.len() as u64 != len {
        return Err(Failure::new(response.unexpected("sent too little"), true));
    }
    Ok(Answer::Part(range.total, data))
}
