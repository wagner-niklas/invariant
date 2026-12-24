//! Where uploaded files are kept: in the data directory, or in the object storage that
//! `INVARIANT_STORAGE` names. Both are used in the same way.
//!
//! | `INVARIANT_STORAGE` | Signs in with |
//! | --- | --- |
//! | `s3://bucket/folder` | `AWS_*`, or the role of the machine. `AWS_ENDPOINT` for another S3 service |
//! | `az://container/folder` | `AZURE_*`, or a managed identity |
//! | `gs://bucket/folder` | `GOOGLE_*`, or the account of the machine |
//!
//! What is known of the files, `files.json`, always stays in the data directory.

use anyhow::{Context, Result, anyhow, bail};
use datafusion::execution::runtime_env::RuntimeEnv;
use futures::{StreamExt, TryStreamExt};
use object_store::buffered::BufWriter;
use object_store::local::LocalFileSystem;
use object_store::path::Path as At;
use object_store::{Error, ObjectStore, ObjectStoreExt, PutMode, PutOptions};
use std::path::Path;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use url::Url;

#[derive(Clone)]
pub struct Storage {
    store: Arc<dyn ObjectStore>,
    folder: At,
    /// The address of the bucket, or of the folder on this machine, without a slash at its end.
    address: String,
    remote: bool,
}

impl std::fmt::Debug for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Storage({})", self.address)
    }
}

impl Storage {
    /// As the environment says.
    pub fn of_server(folder: &Path) -> Result<Storage> {
        match std::env::var("INVARIANT_STORAGE").ok().filter(|v| !v.trim().is_empty()) {
            Some(url) => Storage::remote(url.trim(), std::env::vars()),
            None => Storage::local(folder),
        }
    }

    /// A folder of this machine, which is made when it is not there.
    pub fn local(folder: &Path) -> Result<Storage> {
        std::fs::create_dir_all(folder)?;
        let folder = folder.canonicalize()?;
        let address = Url::from_directory_path(&folder).map_err(|_| anyhow!("{} is no absolute path", folder.display()))?;
        let store = LocalFileSystem::new_with_prefix(&folder)?.with_automatic_cleanup(true);
        Ok(Storage { store: Arc::new(store), folder: At::default(), address: address.as_str().trim_end_matches('/').into(), remote: false })
    }

    pub fn remote(url: &str, settings: impl IntoIterator<Item = (String, String)>) -> Result<Storage> {
        let url = Url::parse(url).with_context(|| format!("INVARIANT_STORAGE is not an address: {url}"))?;
        if !["s3", "az", "gs"].contains(&url.scheme()) || url.host_str().is_none() {
            bail!("INVARIANT_STORAGE has to begin with s3://, az:// or gs:// and the name of a bucket");
        }
        if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
            bail!("INVARIANT_STORAGE is only an address. Keys belong into the variables of the provider, such as AWS_ACCESS_KEY_ID");
        }
        // Other variables of the machine could be called like a setting.
        let own = settings.into_iter().filter(|(k, v)| !v.is_empty() && ["AWS_", "AZURE_", "GOOGLE_"].iter().any(|p| k.starts_with(p)));
        let (store, folder) = object_store::parse_url_opts(&url, own).map_err(|e| anyhow!("the object storage {url} cannot be used: {e}"))?;
        Ok(Storage { store: Arc::from(store), folder, address: url[..url::Position::BeforePath].into(), remote: true })
    }

    /// Nowhere: a server without a data directory takes no uploads.
    pub fn nowhere() -> Storage {
        Storage { store: Arc::new(object_store::memory::InMemory::new()), folder: At::default(), address: "memory://".into(), remote: false }
    }

    pub fn is_remote(&self) -> bool {
        self.remote
    }

    /// In words, for people.
    pub fn place(&self) -> String {
        if self.remote { format!("{}/{}", self.address, self.folder) } else { "this server".into() }
    }

    fn at(&self, name: &str) -> At {
        name.split('/').filter(|p| !p.is_empty()).fold(self.folder.clone(), |at, p| at.join(p))
    }

    /// How DataFusion finds a file, once it knows of this storage.
    pub fn url(&self, name: &str) -> String {
        format!("{}/{}", self.address, self.at(name))
    }

    /// The object store that holds everything, whole, and the address of a folder in it.
    pub fn table(&self, name: &str) -> Result<(Arc<dyn ObjectStore>, Url)> {
        // The store of a folder on this machine is rooted there; delta-rs roots it by the address.
        let store: Arc<dyn ObjectStore> = if self.address.starts_with("file:") { Arc::new(LocalFileSystem::new()) } else { self.store.clone() };
        Ok((store, Url::parse(&self.url(name))?))
    }

    /// Lets the queries of this runtime read from here. Files of this machine need nothing.
    pub fn register(&self, runtime: &RuntimeEnv) {
        if let (true, Ok(url)) = (self.remote, Url::parse(&self.address)) {
            runtime.register_object_store(&url, self.store.clone());
        }
    }

    /// Stores a file. It is there as a whole or not at all.
    pub async fn put(&self, name: &str, from: &Path) -> Result<()> {
        let mut read = tokio::fs::File::open(from).await?;
        let mut to = BufWriter::new(self.store.clone(), self.at(name));
        let copied = async {
            tokio::io::copy(&mut read, &mut to).await?;
            to.shutdown().await
        }
        .await;
        if let Err(e) = copied {
            let _ = to.abort().await;
            return Err(anyhow!("a file could not be stored in {}: {e}", self.place()));
        }
        Ok(())
    }

    /// Stores something under a name that nothing may have yet.
    pub async fn create(&self, name: &str, bytes: Vec<u8>) -> Result<()> {
        let only_new = PutOptions { mode: PutMode::Create, ..Default::default() };
        match self.store.put_opts(&self.at(name), bytes.into(), only_new).await {
            Ok(_) => Ok(()),
            Err(Error::AlreadyExists { .. } | Error::Precondition { .. }) => bail!("{name} is there already in {}: does another server write into the same folder?", self.place()),
            Err(e) => bail!("a file could not be stored in {}: {e}", self.place()),
        }
    }

    /// A stored file from its start, a piece at a time.
    pub async fn read(&self, name: &str) -> Result<impl futures::Stream<Item = std::io::Result<Vec<u8>>> + Send + 'static + use<>> {
        let found = self.store.get(&self.at(name)).await.map_err(|e| match e {
            Error::NotFound { .. } => anyhow!("{name} is missing in {}", self.place()),
            e => anyhow!("{name} could not be read from {}: {e}", self.place()),
        })?;
        Ok(found.into_stream().map(|b| b.map(|b| b.to_vec()).map_err(std::io::Error::other)))
    }

    /// Copies a stored file to this machine.
    pub async fn fetch(&self, name: &str, to: &Path) -> Result<()> {
        let mut parts = Box::pin(self.read(name).await?);
        let mut file = tokio::fs::File::create(to).await?;
        while let Some(part) = parts.next().await {
            file.write_all(&part?).await?;
        }
        Ok(file.flush().await?)
    }

    pub async fn has(&self, name: &str) -> bool {
        self.store.head(&self.at(name)).await.is_ok()
    }

    /// Deletes a file. One that is gone already is fine.
    pub async fn delete(&self, name: &str) -> Result<()> {
        match self.store.delete(&self.at(name)).await {
            Ok(()) | Err(Error::NotFound { .. }) => Ok(()),
            Err(e) => bail!("{name} could not be deleted from {}: {e}", self.place()),
        }
    }

    /// Everything below a folder, by the names that the other calls take.
    pub async fn below(&self, folder: &str) -> Result<Vec<String>> {
        let own = self.folder.parts().count();
        let at = self.at(folder);
        let all: Vec<_> = self.store.list(Some(&at)).try_collect().await.map_err(|e| anyhow!("{} cannot be listed: {e}", self.place()))?;
        Ok(all.into_iter().map(|m| m.location.parts().skip(own).map(|p| p.as_ref().to_string()).collect::<Vec<_>>().join("/")).collect())
    }

    pub async fn delete_below(&self, folder: &str) -> Result<()> {
        for name in self.below(folder).await? {
            self.delete(&name).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_folder_keeps_what_it_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let s = Storage::local(&dir.path().join("a b")).unwrap();
        let file = dir.path().join("x");
        std::fs::write(&file, "hello").unwrap();
        s.put("src/t/x.csv", &file).await.unwrap();
        s.create("src/t/_log/0.json", b"{}".to_vec()).await.unwrap();
        assert!(s.create("src/t/_log/0.json", b"{}".to_vec()).await.unwrap_err().to_string().contains("another server"));
        assert_eq!(s.below("src/t").await.unwrap().len(), 2);
        assert!(s.url("src/t/x.csv").ends_with("/a%20b/src/t/x.csv"));
        s.fetch("src/t/x.csv", &file).await.unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"hello");
        s.delete_below("src/t").await.unwrap();
        s.delete("src/t/x.csv").await.unwrap();
        assert!(s.below("src").await.unwrap().is_empty() && s.read("src/t/x.csv").await.is_err());
        assert!(Storage::remote("s3://key:secret@bucket/x", []).is_err() && Storage::remote("ftp://x/y", []).is_err());
    }
}
