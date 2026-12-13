//! Prova su dispositivo reale tramite adb: installazione, avvio, primo piano e schermata.

use super::*;

pub(super) fn verify_on_device(
    job: &mut Job,
    root: &Path,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    project: &Project,
    require_device: bool,
) -> Result<Option<tempfile::NamedTempFile>> {
    job.status = "Verifica APK".into();
    let (ok, report) = check(job, root, stop, notify, AndroidOperation::Verify)?;
    ensure!(
        ok && report.contains("launchable-activity:")
            && report.contains(&format!("name='{}.MainActivity'", project.package)),
        "L'APK non contiene l'Activity di avvio attesa"
    );
    let (captures, reviewer_image) = device_check(job, root, stop, notify, project)?;
    ensure!(
        !require_device || !captures.is_empty(),
        "Ricollega il dispositivo per verificare la modifica del supervisore"
    );
    job.artifacts = vec![APK.into()];
    job.artifacts.extend(captures);
    job.latest_evidence = report;
    save(job)?;
    Ok(reviewer_image)
}

pub(super) fn device_check(
    job: &Job,
    root: &Path,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    project: &Project,
) -> Result<(Vec<String>, Option<tempfile::NamedTempFile>)> {
    let adb = android_sdk()?.join("platform-tools/adb.exe");
    if !adb.is_file() {
        event(
            job,
            notify,
            "Android · avvio sul dispositivo non eseguito: ADB assente",
        )?;
        return Ok((Vec::new(), None));
    }
    let listed = provider::hidden(&adb).arg("devices").output()?;
    ensure!(
        listed.status.success(),
        "ADB non riesce a elencare i dispositivi"
    );
    let devices = String::from_utf8_lossy(&listed.stdout);
    let mut available = devices
        .lines()
        .filter_map(|line| line.trim().strip_suffix("\tdevice"));
    let Some(device) = available.next().filter(|_| available.next().is_none()) else {
        event(
            job,
            notify,
            "Android · avvio sul dispositivo non eseguito: serve un solo dispositivo autorizzato",
        )?;
        return Ok((Vec::new(), None));
    };
    ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
    event(
        job,
        notify,
        "Android · installazione APK su dispositivo autorizzato",
    )?;
    let mut started = false;
    let (installed, output) = process_output(
        provider::hidden(&adb)
            .args(["-s", device, "install", "-r"])
            .arg(workspace_path(root, APK)?),
        stop,
        &mut started,
    )?;
    ensure!(installed, "Installazione Android fallita: {output}");
    let package = project.device_package();
    let component = format!("{package}/{}.MainActivity", project.package);
    let (launched, output) = process_output(
        provider::hidden(&adb).args(["-s", device, "shell", "am", "start", "-W", "-n", &component]),
        stop,
        &mut started,
    )?;
    ensure!(
        launched && output.contains("Status: ok"),
        "Avvio Android fallito: {output}"
    );
    confirm_foreground(&adb, device, package, stop)?;
    event(
        job,
        notify,
        "Android · Activity avviata e visibile sul dispositivo",
    )?;
    let first = if project.adopted {
        format!("collaudo-android-{}-avvio.png", job.id)
    } else {
        "collaudo-android-avvio.png".to_owned()
    };
    let want_image = (job.settings.quality_gpt
        && !project.teacher_approved
        && project.teacher_directive.is_empty())
        || project.can_review_image(job)
        || project.needs_teacher_proof();
    let (size, image) = screenshot(
        root,
        &adb,
        device,
        package,
        &first,
        want_image && project.tap.is_none(),
    )?;
    if let Some([x, y]) = project.tap {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        let planned = (u32::from(x) * size.0 / 1000, u32::from(y) * size.1 / 1000);
        let (x, y) = visible_start_control(&adb, device, package, size).unwrap_or(planned);
        ensure!(
            focused(&adb, device, package)?,
            "Focus Android cambiato prima del tocco"
        );
        let x = x.to_string();
        let y = y.to_string();
        let (tapped, output) = process_output(
            provider::hidden(&adb).args(["-s", device, "shell", "input", "tap", &x, &y]),
            stop,
            &mut started,
        )?;
        ensure!(tapped, "Tocco Android fallito: {output}");
        confirm_foreground(&adb, device, package, stop)?;
        let second = if project.adopted {
            format!("collaudo-android-{}-interazione.png", job.id)
        } else {
            "collaudo-android-interazione.png".to_owned()
        };
        let (_, image) = screenshot(root, &adb, device, package, &second, want_image)?;
        event(
            job,
            notify,
            "Android · tocco eseguito e schermata acquisita",
        )?;
        return Ok((vec![first, second], image));
    }
    Ok((vec![first], image))
}

pub(super) fn visible_start_control(
    adb: &Path,
    device: &str,
    package: &str,
    size: (u32, u32),
) -> Option<(u32, u32)> {
    let output = provider::hidden(adb)
        .args(["-s", device, "exec-out", "uiautomator", "dump", "/dev/tty"])
        .output()
        .ok()?;
    let tree = String::from_utf8(output.stdout).ok()?;
    let package = format!("package=\"{package}\"");
    let bounds = regex::Regex::new(r#"bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]""#).ok()?;
    let mut candidates = tree.split("<node ").filter_map(|entry| {
        let node = entry.split_once('>')?.0;
        if !node.contains(&package)
            || !node.contains("clickable=\"true\"")
            || !node.contains("enabled=\"true\"")
        {
            return None;
        }
        let span = bounds.captures(node)?;
        let values = (1..=4)
            .map(|idx| span[idx].parse::<u32>())
            .collect::<std::result::Result<Vec<_>, _>>()
            .ok()?;
        let [x1, y1, x2, y2] = *values.as_slice() else {
            return None;
        };
        (x1 < x2 && y1 < y2 && x2 <= size.0 && y2 <= size.1)
            .then_some((x1 + (x2 - x1) / 2, y1 + (y2 - y1) / 2))
    });
    candidates.next().filter(|_| candidates.next().is_none())
}

pub(super) fn confirm_foreground(
    adb: &Path,
    device: &str,
    package: &str,
    stop: &AtomicBool,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        if focused(adb, device, package)? {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "L'Activity Android non è entrata in primo piano entro 12 secondi"
        );
        std::thread::sleep(Duration::from_millis(400));
    }
}

pub(super) fn focused(adb: &Path, device: &str, package: &str) -> Result<bool> {
    let result = provider::hidden(adb)
        .args(["-s", device, "shell", "dumpsys", "window"])
        .output()?;
    Ok(result.status.success()
        && focused_package(&String::from_utf8_lossy(&result.stdout), package))
}

pub(super) fn focused_package(dump: &str, package: &str) -> bool {
    let component = format!("{package}/");
    let mut owners = dump
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("mCurrentFocus="))
        .peekable();
    owners.peek().is_some()
        && owners.all(|entry| {
            entry
                .split_whitespace()
                .any(|word| word.starts_with(&component))
        })
}

pub(super) fn screenshot(
    root: &Path,
    adb: &Path,
    device: &str,
    package: &str,
    name: &str,
    freeze_for_gpt: bool,
) -> Result<((u32, u32), Option<tempfile::NamedTempFile>)> {
    ensure!(
        focused(adb, device, package)?,
        "Focus Android cambiato prima della cattura"
    );
    let output = provider::hidden(adb)
        .args(["-s", device, "exec-out", "screencap", "-p"])
        .output()?;
    let bytes = output.stdout;
    ensure!(
        focused(adb, device, package)?,
        "Focus Android cambiato durante la cattura"
    );
    ensure!(
        output.status.success() && bytes.len() > 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "Screenshot Android non disponibile"
    );
    let width = u32::from_be_bytes(bytes[16..20].try_into()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into()?);
    ensure!(
        (1..=16384).contains(&width) && (1..=16384).contains(&height),
        "Dimensioni screenshot Android non valide"
    );
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(&bytes)?;
    file.persist(workspace_path(root, name)?)?;
    let reviewer_image = if freeze_for_gpt {
        let mut private = tempfile::NamedTempFile::new()?;
        private.write_all(&bytes)?;
        private.flush()?;
        Some(private)
    } else {
        None
    };
    Ok(((width, height), reviewer_image))
}
