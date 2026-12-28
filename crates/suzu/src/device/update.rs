//! The permit follows the blocking operation from reservation to final I/O.
//! Dropping a waiting HTTP handler cannot release a running writer.
use super::*;
use flash::{ChipFamily, ChipFingerprint};
use std::time::Instant;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UpdateState {
    Transferred,
    Failed,
    Uncertain,
    Confirmed,
}
impl std::fmt::Display for UpdateState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Transferred => "transferred",
            Self::Failed => "failed",
            Self::Uncertain => "uncertain",
            Self::Confirmed => "confirmed",
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BootObservation {
    #[default]
    Unobservable,
    Awaiting,
    Confirmed,
    WindowElapsed,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferEvidence {
    #[default]
    Unknown,
    NotStarted,
    Writing,
    Written,
    Uncertain,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateStatus {
    #[serde(default)]
    pub transfer: TransferEvidence,
    pub port: String,
    pub chip: Option<String>,
    pub board: String,
    pub version: String,
    pub state: UpdateState,
    #[serde(default)]
    pub boot: BootObservation,
    pub message: String,
    #[serde(skip)]
    until: Option<Instant>,
}

impl UpdateStatus {
    fn progress(&mut self, step: flash::FlashProgress) {
        if matches!(step, flash::FlashProgress::ErasingAndWriting { .. }) {
            self.transfer = TransferEvidence::Writing;
        }
    }
    fn failed(&mut self, error: &anyhow::Error) {
        if self.transfer == TransferEvidence::Writing {
            self.transfer = TransferEvidence::Uncertain;
            self.state = UpdateState::Uncertain;
            self.message =
                format!("write interrupted, verify running version before retry: {error:#}");
        } else {
            self.state = UpdateState::Failed;
            self.message = format!("{error:#}");
        }
    }
    fn await_boot(&mut self, now: Instant) {
        if self.chip.is_some() {
            self.until = Some(now + Duration::from_secs(30));
            self.boot = BootObservation::Awaiting;
        }
    }
    fn expire(&mut self, now: Instant) -> bool {
        if self.until.is_some_and(|t| now > t) {
            self.until = None;
            self.boot = BootObservation::WindowElapsed;
            self.message.push_str(" (confirmation window elapsed)");
            return true;
        }
        false
    }
}
impl Inner {
    pub(super) fn observe_greeting(&mut self, d: &DeviceSummary) {
        if self.sessions.values().filter(|(id, _)| *id == d.id).count() != 1 {
            return;
        }
        if let Some(u) = self
            .updates
            .iter_mut()
            .rev()
            .find(|u| u.chip.as_ref() == Some(&d.id))
            && u.until.is_some_and(|t| Instant::now() <= t)
            && d.board == u.board
            && d.fw_version == u.version
        {
            u.state = UpdateState::Confirmed;
            u.boot = BootObservation::Confirmed;
            u.message = format!("{} running {} on {}", d.id, d.fw_version, d.endpoint);
            u.until = None;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashPlan {
    pub token: String,
    pub images: BTreeMap<String, Approval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub sha256: String,
    pub pack: String,
}

impl Approval {
    pub fn new(spec: &BoardSpec, digest: &str) -> Self {
        Self {
            sha256: digest.into(),
            pack: sha256_hex(&serde_json::to_vec(spec).expect("serializable board")),
        }
    }
    fn verify(&self, spec: &BoardSpec, digest: &str) -> Result<()> {
        if self.sha256 != digest || self.pack != Self::new(spec, digest).pack {
            bail!("board pack or firmware changed since confirmation; run setup again");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Session {
    id: String,
    generation: u64,
    board: String,
    version: String,
}

pub(super) struct Intent {
    port: String,
    live: Option<Session>,
    usb: Option<(u16, u16)>,
    board: Option<String>,
    automatic: bool,
    epoch: Option<u64>,
    plan: Option<FlashPlan>,
    firmware_dir: Option<PathBuf>,
}

impl Intent {
    fn session(inner: &Inner, port: &str) -> Option<Session> {
        inner
            .devices
            .values()
            .find(|d| d.summary.endpoint == port)
            .map(|d| Session {
                id: d.summary.id.clone(),
                generation: d.generation,
                board: d.summary.board.clone(),
                version: d.summary.fw_version.clone(),
            })
    }

    pub(super) fn recheck(&self, inner: &Inner) -> Result<(), &'static str> {
        if inner.port_generations.get(&self.port).copied() != self.epoch
            || Self::session(inner, &self.port) != self.live
            || inner
                .ports
                .get(&self.port)
                .and_then(|p| p.vid_pid.as_deref())
                .and_then(parse_vid_pid_str)
                != self.usb
        {
            return Err("target changed while waiting for update");
        }
        if inner.sessions.values().any(|(_, port)| port == &self.port) && self.live.is_none() {
            return Err("ambiguous serial endpoint");
        }
        if let Some(session) = &self.live
            && inner
                .sessions
                .values()
                .filter(|(id, _)| *id == session.id)
                .count()
                != 1
        {
            return Err("ambiguous chip ID");
        }
        if inner
            .ports
            .get(&self.port)
            .is_some_and(|p| p.status == PortStatus::Ignored)
        {
            return Err("port ignored by configuration");
        }
        Ok(())
    }
}

pub(super) struct Prepared {
    pub(super) image: Vec<u8>,
    pub(super) digest: String,
}

pub(super) fn prepare(
    spec: &BoardSpec,
    dir: Option<&Path>,
    approval: Option<&Approval>,
) -> Result<Prepared> {
    let image = load_firmware_bytes(spec, dir)?;
    match spec.flash_method.as_str() {
        "rp2040-uf2" => {
            rp2040_uf2::required_board_id(spec)?;
            rp2040_uf2::validate_uf2_image(&image)?;
        }
        "esp-slip" => {
            esp_slip::validate_esp_image(spec, &image)?;
        }
        _ => bail!("unsupported flash method"),
    }
    let digest = sha256_hex(&image);
    if let Some(approval) = approval {
        approval.verify(spec, &digest)?;
    }
    Ok(Prepared { image, digest })
}

// Both bundled ESP greetings use the last three factory MAC bytes.
// This is a consistency check, not a globally unique hardware identifier.
fn greeting_id(fp: &ChipFingerprint) -> Result<String> {
    let mac = fp
        .mac_hex
        .as_deref()
        .context("ROM did not report a factory MAC")?
        .replace(':', "");
    let prefix = match fp.family {
        ChipFamily::Esp8266 => "esp8266",
        ChipFamily::Esp32 => "esp32",
        _ => bail!("no greeting identity mapping for this family; use explicit offline setup"),
    };
    if mac.len() != 12 || !mac.bytes().all(|c| c.is_ascii_hexdigit()) {
        bail!("invalid factory MAC");
    }
    Ok(format!("{prefix}-{}", &mac[6..]))
}

fn check_chip(session: &Session, fp: &ChipFingerprint) -> Result<()> {
    if session.id != greeting_id(fp)? {
        bail!("ROM identity differs from the live greeting; refusing erase");
    }
    Ok(())
}

impl DeviceManager {
    pub fn stop_admitting_updates(&self) {
        self.shutting_down
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub async fn drain_updates(&self) {
        self.stop_admitting_updates();
        // Queued requests check the closed flag before starting work.
        if let Ok(permit) = self.flash_lock.acquire().await {
            self.flash_lock.close();
            drop(permit);
        }
    }

    pub async fn flash_target(
        &self,
        target: &str,
        board: Option<&str>,
        dir: Option<&Path>,
    ) -> Result<String, String> {
        self.flash_checked(target, board, dir, None, None).await
    }

    fn capture(
        &self,
        target: &str,
        board: Option<&str>,
        dir: Option<&Path>,
        generation: Option<u64>,
    ) -> Result<Intent, String> {
        if let Some(b) = board
            && self.manifest.by_id(b).is_none()
        {
            return Err(format!("unknown board '{b}'"));
        }
        let port = self
            .resolve_port_for_target(target)
            .ok_or_else(|| format!("target '{target}' did not resolve to a serial port"))?;
        let intent = {
            let inner = self.inner.lock().unwrap();
            let live = Intent::session(&inner, &port);
            if let Some(g) = generation
                && !live
                    .as_ref()
                    .is_some_and(|s| s.generation == g && s.id == target)
            {
                return Err("original session ended".into());
            }
            if target.trim() != port && !live.as_ref().is_some_and(|s| s.id == target.trim()) {
                return Err("target session changed".into());
            }
            if let (Some(b), Some(s)) = (board, &live)
                && b != s.board
            {
                return Err("board differs from live greeting".into());
            }
            let usb = inner
                .ports
                .get(&port)
                .and_then(|p| p.vid_pid.as_deref())
                .and_then(parse_vid_pid_str);
            let epoch = inner.port_generations.get(&port).copied();
            if live.is_none()
                && (epoch.is_none()
                    || !inner
                        .ports
                        .get(&port)
                        .is_some_and(|p| p.status == PortStatus::Candidate))
            {
                return Err("target is not an available serial candidate".into());
            }
            Intent {
                epoch,
                port,
                usb,
                board: board
                    .map(str::to_owned)
                    .or_else(|| live.as_ref().map(|s| s.board.clone())),
                live,
                automatic: generation.is_some(),
                plan: None,
                firmware_dir: dir.map(Path::to_owned),
            }
        };
        intent
            .recheck(&self.inner.lock().unwrap())
            .map_err(str::to_owned)?;
        Ok(intent)
    }

    // Resolve the finite list of eligible images without opening any port.
    // A shared USB bridge can require a later ROM check to choose between them.
    fn plan_for(&self, i: &Intent) -> Result<FlashPlan> {
        let token = i.epoch.context("target no longer present")?.to_string();
        let choices = if let Some(id) = &i.board {
            vec![self.manifest.by_id(id).context("unsupported live board")?]
        } else {
            let (v, p) = i.usb.context("missing USB identity; select a board")?;
            self.manifest.matching_usb(v, p)
        };
        let mut images = BTreeMap::new();
        for spec in choices {
            let p = prepare(spec, i.firmware_dir.as_deref(), None)?;
            images.insert(spec.id.clone(), Approval::new(spec, &p.digest));
        }
        if images.is_empty() {
            bail!("no supported board for this target");
        }
        Ok(FlashPlan { token, images })
    }

    pub fn preview_flash(&self, target: &str, dir: Option<&Path>) -> Result<FlashPlan, String> {
        let i = self.capture(target, None, dir, None)?;
        let plan = self.plan_for(&i).map_err(|e| format!("{e:#}"))?;
        i.recheck(&self.inner.lock().unwrap())
            .map_err(str::to_owned)?;
        Ok(plan)
    }

    pub fn expire_confirmations(&self, now: Instant) {
        let mut inner = self.inner.lock().expect("device lock");
        let mut changed = false;
        for update in &mut inner.updates {
            changed |= update.expire(now);
        }
        drop(inner);
        if changed {
            let _ = self.inventory_tx.send(());
        }
    }

    fn retain_update(&self, update: UpdateStatus) {
        let mut g = self.inner.lock().unwrap();
        if g.updates.len() >= 32 {
            g.updates.pop_front();
        }
        g.updates.push_back(update);
        drop(g);
        let _ = self.inventory_tx.send(());
    }

    pub async fn flash_checked(
        &self,
        target: &str,
        board: Option<&str>,
        dir: Option<&Path>,
        automatic: Option<(u64, &str)>,
        plan: Option<FlashPlan>,
    ) -> Result<String, String> {
        let mut intent = match self.capture(
            target,
            board,
            dir,
            automatic.map(|(generation, _)| generation),
        ) {
            Ok(i) => i,
            Err(message) => {
                if let Some((_, port)) = automatic {
                    self.record_rejection(target, board.unwrap_or_default(), port, &message);
                }
                return Err(message);
            }
        };
        if let Some(p) = plan {
            if Some(p.token.as_str()) != intent.epoch.map(|g| g.to_string()).as_deref() {
                return Err("target changed since confirmation".into());
            }
            intent.plan = Some(p);
        } else {
            let manager = self.clone();
            let (i, prepared) = tokio::task::spawn_blocking(move || {
                let result = manager.plan_for(&intent);
                (intent, result)
            })
            .await
            .map_err(|e| e.to_string())?;
            intent = i;
            match prepared {
                Ok(p) => intent.plan = Some(p),
                Err(e) => return self.run_update(intent, move |_, _, _, _| Err(e)).await,
            }
        }
        self.run_update(intent, Self::transfer).await
    }

    fn record_rejection(&self, chip: &str, board: &str, port: &str, message: &str) {
        self.retain_update(UpdateStatus {
            port: port.into(),
            chip: Some(chip.into()),
            board: board.into(),
            version: self
                .manifest
                .by_id(board)
                .map(|s| s.firmware_version.clone())
                .unwrap_or_default(),
            state: UpdateState::Failed,
            transfer: TransferEvidence::NotStarted,
            boot: BootObservation::Unobservable,
            message: message.into(),
            until: None,
        });
    }

    async fn run_update<F>(&self, intent: Intent, work: F) -> Result<String, String>
    where
        F: FnOnce(&Self, &Intent, &mut UpdateStatus, &mut Option<PortLease>) -> Result<()>
            + Send
            + 'static,
    {
        let stopped = || {
            if intent.automatic
                && let Some(original) = &intent.live
            {
                self.record_rejection(
                    &original.id,
                    &original.board,
                    &intent.port,
                    "daemon stopping",
                );
            }
            "daemon stopping".to_owned()
        };
        let permit = self
            .flash_lock
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| stopped())?;
        if self
            .shutting_down
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(stopped());
        }
        let manager = self.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut lease = None;
            let mut update = UpdateStatus {
                port: intent.port.clone(),
                chip: intent.live.as_ref().map(|s| s.id.clone()),
                board: intent.board.clone().unwrap_or_default(),
                version: intent
                    .board
                    .as_deref()
                    .and_then(|b| manager.manifest.by_id(b))
                    .map(|b| b.firmware_version.clone())
                    .unwrap_or_default(),
                state: UpdateState::Transferred,
                transfer: TransferEvidence::NotStarted,
                boot: BootObservation::Unobservable,
                message: String::new(),
                until: None,
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                work(&manager, &intent, &mut update, &mut lease)
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("update worker panicked")));
            let reply = match result {
                Err(e) => {
                    update.failed(&e);
                    Err(update.message.clone())
                }
                Ok(()) => {
                    update.transfer = if update.state == UpdateState::Uncertain {
                        TransferEvidence::Uncertain
                    } else {
                        TransferEvidence::Written
                    };
                    update.await_boot(Instant::now());
                    Ok(format!("{}: {}", update.state, update.message))
                }
            };
            manager.retain_update(update);
            drop(lease);
            reply
        })
        .await
        .map_err(|e| e.to_string())?
    }

    fn transfer(
        &self,
        i: &Intent,
        status: &mut UpdateStatus,
        lease: &mut Option<PortLease>,
    ) -> Result<()> {
        let board = i.board.as_deref();
        let spec = if let Some(id) = board {
            Some(self.manifest.by_id(id).context("unsupported live board")?)
        } else if i.usb.is_some_and(|(v, p)| {
            v == 0x2e8a
                || v == 0x239a
                || self
                    .manifest
                    .matching_usb(v, p)
                    .iter()
                    .any(|s| s.flash_method == "rp2040-uf2")
        }) {
            Some(resolve_rp2040_spec(&self.manifest, None, None, i.usb)?)
        } else {
            None
        };
        let plan = i.plan.as_ref().context("missing firmware approval")?;
        let load = |s: &'_ BoardSpec| -> Result<Vec<u8>> {
            let approval = plan
                .images
                .get(&s.id)
                .context("board not in approved selection")?;
            Ok(prepare(s, i.firmware_dir.as_deref(), Some(approval))?.image)
        };
        // Freeze the exact verified bytes before handoff, even for an
        // unresolved candidate whose family will be selected in the ROM.
        let mut images = BTreeMap::new();
        for id in plan.images.keys() {
            let s = self.manifest.by_id(id).context("unknown approved board")?;
            images.insert(s.id.clone(), load(s)?);
        }
        if images.is_empty() || spec.is_some_and(|s| !images.contains_key(&s.id)) {
            bail!("board not in approved selection");
        }
        let uf2 = spec.and_then(|s| {
            if s.flash_method == "rp2040-uf2" {
                s.uf2_board_id.as_deref()
            } else {
                None
            }
        });
        if i.automatic {
            let s = spec.context("no confirmed board")?;
            let live = i.live.as_ref().context("session lost")?;
            if !manifest::semver_is_older(&live.version, &s.firmware_version) {
                bail!("not an upgrade");
            }
            if !s.automatic_eligible(&live.version) {
                // Board-ID is shared by every RP2040 in BOOTSEL. Directory
                // existence cannot establish either automount or unit identity.
                bail!(
                    "manual BOOTSEL setup required: cannot associate a mounted UF2 volume with this unit; use suzu setup --port <drive>"
                );
            }
        }
        if uf2.is_some() {
            rp2040_uf2::check_mount_access()?;
        }
        let existing = uf2.map(|id| {
            rp2040_uf2::find_uf2_volumes(id)
                .into_iter()
                .map(|v| v.root)
                .collect::<HashSet<_>>()
        });
        if self
            .shutting_down
            .load(std::sync::atomic::Ordering::Acquire)
        {
            bail!("daemon stopping");
        }
        *lease = Some(
            self.reserve_port(&i.port, Some(i))
                .map_err(anyhow::Error::msg)?,
        );
        self.mark_port_updating(&i.port);
        self.handoff(i, uf2.is_some())?;
        let (spec, digest) = if let (Some(id), Some(old)) = (uf2, existing) {
            let s = spec.context("missing prepared UF2")?;
            let image = images.remove(&s.id).context("missing approved image")?;
            if i.live.is_none() {
                rp2040_uf2::trigger_bootloader_serial(&i.port)?;
            }
            let vol = rp2040_uf2::wait_for_new_uf2_volume(id, &old, Duration::from_secs(20))?;
            let info =
                rp2040_uf2::flash_volume(&vol.root, s, &image, &mut |step| status.progress(step))?;
            if info.uncertain {
                status.state = UpdateState::Uncertain;
            }
            (s, sha256_hex(&image))
        } else {
            let (spec, fp, image) = esp_slip::flash_port_resolved(
                &i.port,
                |fp| {
                    if let Some(live) = &i.live {
                        check_chip(live, fp)?;
                    }
                    let s = match spec {
                        Some(s) => s,
                        None => resolve_unambiguous_slip_board(&self.manifest, fp, i.usb)?,
                    };
                    verify_fingerprint(s, fp)?;
                    let image = images
                        .remove(&s.id)
                        .context("detected board not in approved selection")?;
                    Ok((s, image))
                },
                &mut |step| status.progress(step),
            )?;
            if status.chip.is_none() {
                status.chip = greeting_id(&fp).ok();
            }
            (spec, sha256_hex(&image))
        };
        status.board = spec.id.clone();
        status.version = spec.firmware_version.clone();
        status.message = format!(
            "{} {} on {} (sha256 {}), running version unconfirmed",
            spec.id,
            spec.firmware_version,
            i.port,
            &digest[..12]
        );
        Ok(())
    }

    fn handoff(&self, i: &Intent, uf2: bool) -> Result<()> {
        let (cancel, boot) = {
            let inner = self.inner.lock().unwrap();
            i.recheck(&inner).map_err(anyhow::Error::msg)?;
            let Some(worker) = inner.serial_workers.get(&i.port) else {
                if i.live.is_some() {
                    bail!("live serial writer unavailable");
                }
                return Ok(());
            };
            (worker.cancel_tx.clone(), worker.boot.clone())
        };
        if uf2 && i.live.is_some() {
            let (ack, result) = std::sync::mpsc::sync_channel(1);
            let claimed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            boot.context("boot writer unavailable")?
                .try_send(BootRequest {
                    claimed: claimed.clone(),
                    deadline: Instant::now() + Duration::from_secs(1),
                    ack,
                })
                .map_err(|_| anyhow::anyhow!("boot writer busy or gone"))?;
            // A queued request can be revoked, but once the driver owns the
            // write, keep the permit and lease through its final acknowledgement.
            match result.recv_timeout(Duration::from_secs(1)) {
                Ok(done) => done?,
                Err(_) if !claimed.swap(true, std::sync::atomic::Ordering::AcqRel) => {
                    bail!("boot writer unavailable before deadline")
                }
                Err(_) => result
                    .recv()
                    .context("boot writer disconnected; check BOOTSEL")??,
            }
        }
        let _ = cancel.send(true);
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.has_serial_worker(&i.port) {
            if Instant::now() >= deadline {
                bail!("serial worker still owns port; refusing write");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        #[cfg(windows)]
        std::thread::sleep(Duration::from_millis(150));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> DeviceManager {
        DeviceManager::new(BoardManifest::embedded())
    }
    fn intent(m: &DeviceManager, port: &str) -> Intent {
        let inner = m.inner.lock().unwrap();
        Intent {
            epoch: inner.port_generations.get(port).copied(),
            port: port.into(),
            live: Intent::session(&inner, port),
            board: None,
            usb: None,
            automatic: false,
            plan: None,
            firmware_dir: None,
        }
    }
    fn attach(m: &DeviceManager, id: &str, port: &str, version: &str) -> u64 {
        m.register(
            id.into(),
            "rp2040-matrix".into(),
            version.into(),
            port.into(),
            Capabilities::default(),
        )
        .0
    }

    #[tokio::test]
    async fn preflight_errors_and_unattended_uf2_never_contact_the_writer() {
        let m = manager();
        let dir = tempfile::tempdir().unwrap();
        let (worker, rx) = m.try_start_serial_worker("A").unwrap();
        let (tx, boots) = std::sync::mpsc::sync_channel(1);
        m.inner
            .lock()
            .unwrap()
            .serial_workers
            .get_mut("A")
            .unwrap()
            .boot = Some(tx);
        let generation = attach(&m, "rp2040-abc", "A", "0.0.1");
        assert!(
            m.flash_target("rp2040-abc", None, Some(dir.path()))
                .await
                .unwrap_err()
                .contains("not found")
        );
        let spec = m.manifest.by_id("rp2040-matrix").unwrap();
        let mut data = load_firmware_bytes(spec, None).unwrap();
        let approval = Approval::new(spec, &sha256_hex(&data));
        data[512] = 0;
        std::fs::write(dir.path().join(&spec.firmware), &data).unwrap();
        assert!(
            m.flash_target("rp2040-abc", None, Some(dir.path()))
                .await
                .unwrap_err()
                .contains("magic")
        );
        assert!(approval.verify(spec, &sha256_hex(&data)).is_err());
        assert!(
            m.flash_checked("rp2040-abc", None, None, Some((generation, "A")), None)
                .await
                .unwrap_err()
                .contains("manual BOOTSEL")
        );
        assert!(!*rx.borrow());
        assert!(boots.try_recv().is_err());
        assert_eq!(
            m.inventory().updates.last().unwrap().state,
            UpdateState::Failed
        );
        drop(worker);
    }

    #[tokio::test]
    async fn stale_detach_and_queued_intent_cannot_act_on_replacement() {
        let m = manager();
        let a = attach(&m, "chip", "A", "0.0.1");
        let old = intent(&m, "A");
        let b = attach(&m, "chip", "B", "0.0.1");
        assert!(m.reserve_port("B", Some(&intent(&m, "B"))).is_err());
        assert!(m.reserve_port("A", Some(&intent(&m, "A"))).is_err());
        m.detach_session("chip", a);
        assert!(m.is_current("chip", b));
        assert!(!m.is_current("chip", a));
        let _ = attach(&m, "other", "A", "0.0.1");
        assert!(m.reserve_port("A", Some(&old)).is_err());
        assert!(!m.is_port_leased("A"));
        assert!(
            m.flash_checked("chip", None, None, Some((a, "A")), None)
                .await
                .is_err()
        );
    }

    #[test]
    fn intervening_busy_state_invalidates_candidate_even_with_identical_usb_metadata() {
        let m = manager();
        let publish = |status| {
            m.update_ports(vec![PortSummary {
                port: "A".into(),
                vid_pid: Some("10c4:ea60".into()),
                status,
                matching_boards: vec![],
                detail: None,
            }])
        };
        publish(PortStatus::Candidate);
        let queued = m.capture("A", None, None, None).unwrap();
        publish(PortStatus::Busy);
        assert!(m.reserve_port("A", Some(&queued)).is_err());
        publish(PortStatus::Candidate);
        assert!(m.reserve_port("A", Some(&queued)).is_err());
        let fresh = m.capture("A", None, None, None).unwrap();
        drop(m.borrow_port("A").unwrap());
        assert!(m.reserve_port("A", Some(&fresh)).is_err());
        assert!(!m.is_port_leased("A"));
    }

    #[tokio::test]
    async fn removed_candidates_and_stale_approvals_fail_before_handoff() {
        let m = manager();
        let summary = PortSummary {
            port: "A".into(),
            vid_pid: Some("10c4:ea60".into()),
            status: PortStatus::Candidate,
            matching_boards: vec![],
            detail: None,
        };
        m.update_ports(vec![summary.clone()]);
        let plan = m.preview_flash("A", None).unwrap();
        assert_eq!(plan.images.len(), 2);
        let queued = m.capture("A", None, None, None).unwrap();
        m.update_ports(vec![summary.clone()]);
        queued.recheck(&m.inner.lock().unwrap()).unwrap();
        m.update_ports(vec![]);
        m.update_ports(vec![summary]);
        assert!(m.reserve_port("A", Some(&queued)).is_err());
        assert!(
            m.flash_checked("A", None, None, None, Some(plan))
                .await
                .unwrap_err()
                .contains("changed")
        );
        assert!(!m.is_port_leased("A"));
    }

    #[tokio::test]
    async fn greeting_and_changed_image_invalidate_a_preview() {
        let m = manager();
        m.update_ports(vec![PortSummary {
            port: "A".into(),
            vid_pid: Some("10c4:ea60".into()),
            status: PortStatus::Candidate,
            matching_boards: vec![],
            detail: None,
        }]);
        let plan = m.preview_flash("A", None).unwrap();
        m.register(
            "esp32-aabbcc".into(),
            "esp32-tdisplay".into(),
            "0.1.1".into(),
            "A".into(),
            Capabilities::default(),
        );
        assert!(
            m.flash_checked("A", None, None, None, Some(plan))
                .await
                .unwrap_err()
                .contains("changed")
        );
        let mut plan = m.preview_flash("esp32-aabbcc", None).unwrap();
        plan.images.get_mut("esp32-tdisplay").unwrap().sha256 = "bad".into();
        assert!(
            m.flash_checked("esp32-aabbcc", None, None, None, Some(plan))
                .await
                .unwrap_err()
                .contains("firmware changed")
        );
        assert!(!m.is_port_leased("A"));
    }

    #[tokio::test]
    async fn unclaimed_boot_can_be_revoked_without_a_late_write() {
        let m = manager();
        let (_worker, _) = m.try_start_serial_worker("A").unwrap();
        let (tx, boots) = std::sync::mpsc::sync_channel(1);
        m.inner
            .lock()
            .unwrap()
            .serial_workers
            .get_mut("A")
            .unwrap()
            .boot = Some(tx);
        attach(&m, "chip", "A", "0.0.1");
        let result = m
            .run_update(intent(&m, "A"), |m, i, _, lease| {
                *lease = Some(m.reserve_port("A", Some(i)).unwrap());
                m.handoff(i, true)
            })
            .await;
        assert!(result.unwrap_err().contains("deadline"));
        assert!(!boots.try_recv().unwrap().start());
        assert!(m.flash_lock.try_acquire().is_ok());
    }

    #[tokio::test]
    async fn early_auto_rejection_keeps_original_target_in_history() {
        let m = manager();
        let generation = attach(&m, "chip", "A", "0.0.1");
        m.detach_session("chip", generation);
        assert!(
            m.flash_checked(
                "chip",
                Some("rp2040-matrix"),
                None,
                Some((generation, "A")),
                None
            )
            .await
            .is_err()
        );
        let outcome = m.inventory().updates.pop().unwrap();
        assert_eq!(outcome.port, "A");
        assert_eq!(outcome.chip.as_deref(), Some("chip"));
        assert_eq!(outcome.board, "rp2040-matrix");
        assert_eq!(outcome.state, UpdateState::Failed);
        assert!(!outcome.message.is_empty());
    }

    #[tokio::test]
    async fn queued_upgrade_rejects_same_board_replacement_before_handoff() {
        let m = manager();
        let register = |id: &str| {
            m.register(
                id.into(),
                "esp8266-oled".into(),
                "0.0.1".into(),
                "A".into(),
                Capabilities::default(),
            )
            .0
        };
        let first = register("001122");
        let permit = m.flash_lock.acquire().await.unwrap();
        let request = m.flash_checked("001122", None, None, Some((first, "A")), None);
        tokio::pin!(request);
        tokio::select! {
            biased;
            result = &mut request => panic!("request bypassed queue: {result:?}"),
            _ = std::future::ready(()) => {}
        }
        m.detach_session("001122", first);
        let second = register("334455");
        drop(permit);
        assert!(request.await.unwrap_err().contains("target changed"));
        assert!(m.is_current("334455", second));
        assert!(!m.is_port_leased("A"));
    }

    #[tokio::test]
    async fn cancellation_during_boot_and_transfer_does_not_release_ownership() {
        let m = manager();
        let (worker, _) = m.try_start_serial_worker("A").unwrap();
        let (tx, boots) = std::sync::mpsc::sync_channel(1);
        m.inner
            .lock()
            .unwrap()
            .serial_workers
            .get_mut("A")
            .unwrap()
            .boot = Some(tx);
        let generation = attach(&m, "chip", "A", "0.0.1");
        let request = intent(&m, "A");
        let (write_started, started) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let update = m.run_update(request, move |m, i, status, lease| {
            *lease = Some(m.reserve_port(&i.port, Some(i)).unwrap());
            m.mark_port_updating(&i.port);
            m.handoff(i, true)?;
            write_started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5))?;
            status.version = "0.1.9".into();
            status.board = "rp2040-matrix".into();
            Ok(())
        });
        let request = tokio::task::spawn_blocking(move || {
            boots.recv_timeout(Duration::from_secs(3)).unwrap()
        });
        let boot = {
            tokio::pin!(update);
            tokio::select! {res=&mut update=>panic!("unexpected completion {res:?}"),b=request=>b.unwrap()}
        };
        assert!(m.is_port_updating("A"));
        assert!(boot.start());
        // Simulate a driver flush that is still in progress past the old
        // acknowledgement timeout. The caller was already dropped above.
        tokio::time::sleep(Duration::from_millis(2100)).await;
        assert!(m.is_port_leased("A"));
        assert!(m.flash_lock.try_acquire().is_err());
        boot.ack.send(Ok(())).unwrap();
        m.detach_session("chip", generation);
        drop(worker);
        started.await.unwrap();
        m.update_ports(Vec::new());
        assert_eq!(m.inventory().ports[0].status, PortStatus::Updating);
        assert!(m.try_start_serial_worker("A").is_none());
        assert!(m.flash_lock.try_acquire().is_err());
        let second = m.run_update(intent(&m, "B"), |_, _, _, _| panic!("queued request ran"));
        assert!(
            tokio::time::timeout(Duration::from_millis(10), second)
                .await
                .is_err()
        );
        release.send(()).unwrap();
        let _permit = m.flash_lock.acquire().await.unwrap();
        assert!(!m.is_port_leased("A"));
        assert_eq!(m.inventory().updates.len(), 1);
        let _ = attach(&m, "other", "C", "0.1.9");
        let wrong = attach(&m, "chip", "D", "0.1.8");
        assert_eq!(m.inventory().updates[0].state, UpdateState::Transferred);
        m.detach_session("chip", wrong);
        let _ = attach(&m, "chip", "E", "0.1.9");
        assert_eq!(m.inventory().updates[0].state, UpdateState::Confirmed);
    }

    #[tokio::test]
    async fn panic_and_drain_failure_release_lease_without_starting_writer() {
        let m = manager();
        let (worker, _) = m.try_start_serial_worker("A").unwrap();
        let res = m
            .run_update(intent(&m, "A"), |m, i, _, lease| {
                *lease = Some(m.reserve_port(&i.port, Some(i)).unwrap());
                m.handoff(i, false)?;
                panic!("writer should never run")
            })
            .await;
        assert!(res.unwrap_err().contains("still owns"));
        drop(worker);
        let res = m
            .run_update(intent(&m, "A"), |m, i, _, lease| {
                *lease = Some(m.reserve_port(&i.port, Some(i)).unwrap());
                panic!("simulated writer failure")
            })
            .await;
        assert!(res.unwrap_err().contains("panicked"));
        assert!(m.flash_lock.try_acquire().is_ok());
        assert!(!m.is_port_leased("A"));
    }

    #[test]
    fn esp_rom_must_match_the_greeting_before_erase() {
        for (family, prefix) in [
            (ChipFamily::Esp32, "esp32"),
            (ChipFamily::Esp8266, "esp8266"),
        ] {
            let session = Session {
                id: format!("{prefix}-aabbcc"),
                board: "test".into(),
                generation: 1,
                version: "1".into(),
            };
            let mut fp = ChipFingerprint {
                family,
                chip_magic: 0,
                mac_hex: Some("24:6f:28:aa:bb:cc".into()),
            };
            assert!(check_chip(&session, &fp).is_ok());
            fp.mac_hex = Some("24:6f:28:aa:bb:dd".into());
            assert!(check_chip(&session, &fp).is_err());
            fp.mac_hex = None;
            assert!(check_chip(&session, &fp).is_err());
        }
    }
    #[test]
    fn no_boot_evidence_is_distinct_from_elapsed() {
        let now = Instant::now();
        let mut s = UpdateStatus {
            state: UpdateState::Uncertain,
            transfer: TransferEvidence::Uncertain,
            boot: BootObservation::Unobservable,
            chip: None,
            board: String::new(),
            version: String::new(),
            message: String::new(),
            port: String::new(),
            until: None,
        };
        s.await_boot(now);
        assert_eq!(s.boot, BootObservation::Unobservable);
        s.chip = Some("chip".into());
        s.await_boot(now);
        assert!(!s.expire(now + Duration::from_secs(30)));
        assert!(s.expire(now + Duration::from_secs(31)));
        assert!(!s.expire(now + Duration::from_secs(32)));
        assert_eq!(s.boot, BootObservation::WindowElapsed);
        assert_eq!(s.state, UpdateState::Uncertain);
    }
    #[test]
    fn interrupted_flash_preserves_transfer_evidence() {
        let mut s = UpdateStatus {
            state: UpdateState::Transferred,
            transfer: TransferEvidence::NotStarted,
            boot: BootObservation::Unobservable,
            chip: None,
            board: String::new(),
            version: String::new(),
            message: String::new(),
            port: String::new(),
            until: None,
        };
        let error = anyhow::anyhow!("peer disappeared");
        s.failed(&error);
        assert_eq!(s.state, UpdateState::Failed);
        s.progress(flash::FlashProgress::ErasingAndWriting { total_bytes: 8192 });
        s.failed(&error);
        assert_eq!(s.transfer, TransferEvidence::Uncertain);
        assert_eq!(s.state, UpdateState::Uncertain);
    }
}
