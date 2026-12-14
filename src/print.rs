//! Bounded snapshot printing through the desktop Print portal.
//!
//! Prepared PDF travels in a sealed memfd; superseded generations are
//! discarded before submission.

use std::os::fd::OwnedFd;

use enzui_core::portal::CancelReason;
use enzui_core::portal::PortalOutcome;
use enzui_core::portal::print::{PrintFormat, PrintReceipt, PrintRequest};

// Bound shaping memory even for very long lines and dense newline runs.
const MAX_CHARACTERS: usize = 256 * 1024;
const MAX_LINES: usize = 10_000;

// The sealed, rewound memfd stays anonymous and owned until the portal consumes it.
pub(crate) fn sealed_document(bytes: &[u8]) -> std::io::Result<OwnedFd> {
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
    use std::io::{Seek, SeekFrom, Write};

    let memfd = memfd_create(
        "enzui-text-print",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .map_err(std::io::Error::from)?;
    let mut file = std::fs::File::from(memfd);
    file.write_all(bytes)?;
    file.flush()?;
    // Rewind so the portal (and any inspector) reads the document from zero.
    file.seek(SeekFrom::Start(0))?;
    // Seal against writes and resizing; reads and seeks stay permitted.
    fcntl_add_seals(
        &file,
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
    )
    .map_err(std::io::Error::from)?;
    Ok(OwnedFd::from(file))
}

// A one-request-at-a-time seam over the print portal.
//
// The real implementation drives [`enzui_core::portal::print`] through a
// `DbusBackend`; a test fixture drives the same reducer paths without a
// printer. Exactly one request is live at a time (a second [`start`] while one
// is live is refused), mirroring the file chooser's one-dialog rule.
//
// [`start`]: PrintSpool::start
pub(crate) trait PrintSpool {
    fn start(&mut self, request: PrintRequest) -> Result<(), PortalOutcome<PrintReceipt>>;

    fn poll(&mut self) -> Option<PortalOutcome<PrintReceipt>>;

    fn cancel(&mut self, reason: CancelReason);

    fn settle(&mut self);

    fn is_live(&self) -> bool;
}

// The live route: the real XDG Print portal over a lazily built `DbusBackend`.
//
// The backend is constructed on first use (it spawns a tokio runtime, so it is
// not built at boot). A construction failure is reported as
// [`PortalOutcome::Unavailable`] — the portal genuinely cannot be reached.
#[cfg(feature = "portal-dbus")]
#[derive(Default)]
pub(crate) struct DbusPrintSpool {
    backend: Option<enzui_core::portal::dbus_backend::DbusBackend>,
    backend_failed: bool,
    pending: Option<enzui_core::portal::print::PendingPrint>,
    queued: Option<PrintRequest>,
}

#[cfg(feature = "portal-dbus")]
impl DbusPrintSpool {
    fn backend_mut(&mut self) -> Option<&mut enzui_core::portal::dbus_backend::DbusBackend> {
        if self.backend.is_none() && !self.backend_failed {
            match enzui_core::portal::dbus_backend::DbusBackend::new() {
                Ok(backend) => self.backend = Some(backend),
                Err(_) => self.backend_failed = true,
            }
        }
        self.backend.as_mut()
    }
}

#[cfg(feature = "portal-dbus")]
impl PrintSpool for DbusPrintSpool {
    fn start(&mut self, request: PrintRequest) -> Result<(), PortalOutcome<PrintReceipt>> {
        if self.is_live() {
            return Err(PortalOutcome::Failed);
        }
        if self.backend_mut().is_none() {
            return Err(PortalOutcome::Unavailable);
        }
        self.queued = Some(request);
        Ok(())
    }

    fn poll(&mut self) -> Option<PortalOutcome<PrintReceipt>> {
        use enzui_core::portal::backend::PortalBackend;

        let backend = self.backend.as_mut()?;
        // This backend serves only printing; its first completion settles bounded readiness.
        if backend
            .completion_signal()
            .is_some_and(|signal| signal.generation() > 0)
            && let Some(request) = self.queued.take()
        {
            match request.start(backend) {
                Ok(pending) => self.pending = Some(pending),
                Err(outcome) => return Some(outcome),
            }
        }
        self.pending.as_mut()?.poll(backend)
    }

    fn cancel(&mut self, reason: CancelReason) {
        self.queued = None;
        if let Some(pending) = self.pending.as_mut() {
            let _ = pending.cancel(reason);
        }
    }

    fn settle(&mut self) {
        self.queued = None;
        if let (Some(backend), Some(pending)) = (self.backend.as_mut(), self.pending.as_mut()) {
            let _ = pending.settle(backend);
        }
        self.pending = None;
    }

    fn is_live(&self) -> bool {
        self.queued.is_some() || self.pending.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrintStatus {
    // The spool accepted the whole document for the printer.
    Submitted,
    // The spool accepted the job, but only `pages` were
    // sent because the document exceeded the rendering bound.
    SubmittedTruncated { pages: usize },
    // The user cancelled the print dialog (or the app/parent cancelled it).
    Cancelled,
    Unavailable,
    Failed,
}

impl PrintStatus {
    // Success, warning and cancellation toasts dismiss themselves; failures
    // stay until the user dismisses them.
    #[must_use]
    pub(crate) const fn expires(&self) -> bool {
        matches!(
            self,
            Self::Submitted | Self::SubmittedTruncated { .. } | Self::Cancelled
        )
    }
}

#[must_use]
pub(crate) fn outcome_status(outcome: &PortalOutcome<PrintReceipt>) -> PrintStatus {
    match outcome {
        PortalOutcome::Completed(_) => PrintStatus::Submitted,
        PortalOutcome::Cancelled(_) => PrintStatus::Cancelled,
        PortalOutcome::Denied => PrintStatus::Failed,
        PortalOutcome::NotDeclared => PrintStatus::Unavailable,
        PortalOutcome::Unsupported => PrintStatus::Unavailable,
        PortalOutcome::Unavailable => PrintStatus::Unavailable,
        PortalOutcome::ParentUnavailable => PrintStatus::Failed,
        PortalOutcome::Failed => PrintStatus::Failed,
    }
}

impl PrintStatus {
    #[must_use]
    pub(crate) fn banner(&self) -> String {
        match self {
            PrintStatus::Submitted => {
                enzui_core::localization::text("text-sent-to-the-printer-b35f62")
            }
            PrintStatus::SubmittedTruncated { pages } => {
                enzui_core::localized!("text-sent-the-first-pages-pages-to-the-4064f3", "pages" => pages)
            }
            PrintStatus::Cancelled => {
                enzui_core::localization::text("text-printing-was-cancelled-c107b0")
            }
            PrintStatus::Unavailable => enzui_core::localization::text(
                "text-printing-is-unavailable-no-print-service-answered-004122",
            ),
            PrintStatus::Failed => enzui_core::localization::text(
                "text-printing-failed-nothing-was-sent-to-the-18a5b6",
            ),
        }
    }
}

// A rendered, sealed print document handed from the off-thread render back to
// the reducer.
#[derive(Debug)]
pub(crate) struct PreparedDocument {
    // The owned, sealed, seekable descriptor positioned at byte zero.
    pub document: OwnedFd,
    pub pages: usize,
    // Whether the document was truncated to a bound.
    pub truncated: bool,
    pub title: String,
}

// Cloned messages share one sealed descriptor; exactly one consumer may take it.
#[derive(Debug, Clone)]
pub(crate) struct PreparedHandoff(std::sync::Arc<std::sync::Mutex<Option<PreparedDocument>>>);

impl PreparedHandoff {
    pub(crate) fn new(document: PreparedDocument) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(Some(document))))
    }

    #[must_use]
    pub(crate) fn take(&self) -> Option<PreparedDocument> {
        self.0.lock().ok().and_then(|mut slot| slot.take())
    }
}

// A typed reason the off-thread render could not produce a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrintRenderError {
    // The owned descriptor could not be created or sealed.
    Descriptor(String),
}

// Render `text` to bounded PDF and place it in an owned sealed
// descriptor. Runs off the reducer; the empty document renders one blank page.
//
// # Errors
//
// Returns [`PrintRenderError::Descriptor`] if the sealed memfd cannot be built.
pub(crate) fn prepare_document(
    text: &str,
    title: &str,
) -> Result<PreparedHandoff, PrintRenderError> {
    use enzui_widgets::print_pdf::{PageSetup, PdfDocument, TextStyle};
    let mut lines = 0;
    let end = text
        .char_indices()
        .take(MAX_CHARACTERS + 1)
        .enumerate()
        .find_map(|(count, (offset, ch))| {
            lines += usize::from(ch == '\n');
            (count == MAX_CHARACTERS || lines == MAX_LINES).then_some(offset)
        })
        .unwrap_or(text.len());
    let mut pdf = PdfDocument::new(PageSetup::A4);
    pdf.title(title).text(
        text.get(..end).expect("character boundary selected above"),
        TextStyle {
            font: iced::Font::MONOSPACE,
            ..TextStyle::BODY
        },
    );
    let (bytes, pages) = pdf
        .render_with_page_count()
        .map_err(|e| PrintRenderError::Descriptor(e.to_string()))?;
    let document =
        sealed_document(&bytes).map_err(|e| PrintRenderError::Descriptor(e.to_string()))?;
    Ok(PreparedHandoff::new(PreparedDocument {
        document,
        pages,
        truncated: end < text.len(),
        title: title.to_owned(),
    }))
}

#[derive(Debug, Clone)]
pub(crate) struct PrintJob {
    // This job's monotonic id; a prepared document at a different generation
    // is stale and refused.
    pub generation: u64,
    // Whether the spool has accepted a live request for this job.
    pub live: bool,
    pub pages: usize,
    // Whether the prepared document hit the page/byte bound. A completed
    // truncated job settles as [`PrintStatus::SubmittedTruncated`], never as a
    // plain full submission.
    pub truncated: bool,
}

// App-side print controller: the spool seam plus the single tracked job and
// the last visible status.
pub(crate) struct PrintState {
    spool: Box<dyn PrintSpool>,
    job: Option<PrintJob>,
    status: Option<PrintStatus>,
    generation: u64,
    parent: Option<crate::portal_parent::ParentLease>,
}

impl std::fmt::Debug for PrintState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrintState")
            .field("job", &self.job)
            .field("status", &self.status)
            .field("generation", &self.generation)
            .field("live", &self.spool.is_live())
            .finish()
    }
}

impl Default for PrintState {
    fn default() -> Self {
        Self::with_spool(default_spool())
    }
}

fn default_spool() -> Box<dyn PrintSpool> {
    #[cfg(feature = "portal-dbus")]
    {
        Box::new(DbusPrintSpool::default())
    }
    #[cfg(not(feature = "portal-dbus"))]
    {
        Box::new(UnavailableSpool)
    }
}

// A spool that reports the portal as unavailable — the honest state when
// `portal-dbus` is not compiled in.
#[cfg(not(feature = "portal-dbus"))]
struct UnavailableSpool;

#[cfg(not(feature = "portal-dbus"))]
impl PrintSpool for UnavailableSpool {
    fn start(&mut self, _request: PrintRequest) -> Result<(), PortalOutcome<PrintReceipt>> {
        Err(PortalOutcome::Unavailable)
    }
    fn poll(&mut self) -> Option<PortalOutcome<PrintReceipt>> {
        None
    }
    fn cancel(&mut self, _reason: CancelReason) {}
    fn settle(&mut self) {}
    fn is_live(&self) -> bool {
        false
    }
}

impl PrintState {
    // Build a controller over a specific spool (tests inject a fixture).
    #[must_use]
    pub(crate) fn with_spool(spool: Box<dyn PrintSpool>) -> Self {
        Self {
            spool,
            job: None,
            status: None,
            generation: 0,
            parent: None,
        }
    }

    #[must_use]
    pub(crate) fn status(&self) -> Option<&PrintStatus> {
        self.status.as_ref()
    }

    // Identifies the shown outcome, so its dismissal timer restarts when a
    // later job or a different outcome replaces it.
    #[must_use]
    pub(crate) fn status_key(&self) -> Option<(u64, std::mem::Discriminant<PrintStatus>)> {
        self.status
            .as_ref()
            .map(|status| (self.generation, std::mem::discriminant(status)))
    }

    // Whether a print is in progress (a job is tracked or the spool is live).
    #[must_use]
    pub(crate) fn is_busy(&self) -> bool {
        self.job.is_some() || self.spool.is_live()
    }

    // Whether the user has admitted a live print, so a window close must
    // settle it. False when nothing was ever started.
    #[must_use]
    pub(crate) fn has_admitted_inflight(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.live) || self.spool.is_live()
    }

    // An admitted spool cannot be superseded; generation exhaustion leaves the job intact.
    pub(crate) fn begin(&mut self) -> Option<u64> {
        if self.has_admitted_inflight() {
            return None;
        }
        let generation = self.generation.checked_add(1)?;
        self.generation = generation;
        self.status = None;
        self.job = Some(PrintJob {
            generation,
            live: false,
            pages: 0,
            truncated: false,
        });
        Some(generation)
    }

    // The current job's generation, if a job is tracked.
    #[must_use]
    pub(crate) fn current_generation(&self) -> Option<u64> {
        self.job.as_ref().map(|j| j.generation)
    }

    pub(crate) fn submit_parented(
        &mut self,
        generation: u64,
        document: PreparedDocument,
        parent: crate::portal_parent::ParentLease,
    ) {
        if self.current_generation() != Some(generation) || self.has_admitted_inflight() {
            return;
        }
        if !parent.is_alive() {
            self.render_failed(generation, None);
            return;
        }
        let request = build_request(document.document, &document.title, parent.handle());
        match self.spool.start(request) {
            Ok(()) => {
                let job = self.job.as_mut().expect("current print job");
                job.live = true;
                job.pages = document.pages;
                job.truncated = document.truncated;
                self.parent = Some(parent);
            }
            Err(outcome) => {
                self.status = Some(outcome_status(&outcome));
                self.job = None;
            }
        }
    }

    pub(crate) fn poll(&mut self) {
        if self
            .parent
            .as_ref()
            .is_some_and(|parent| !parent.is_alive())
        {
            self.abort_for_close();
            self.status = Some(PrintStatus::Cancelled);
            return;
        }
        if !self.spool.is_live() {
            return;
        }
        if let Some(outcome) = self.spool.poll() {
            self.spool.settle();
            let status = match &outcome {
                PortalOutcome::Completed(_) if self.job.as_ref().is_some_and(|j| j.truncated) => {
                    let pages = self.job.as_ref().map_or(0, |j| j.pages);
                    PrintStatus::SubmittedTruncated { pages }
                }
                other => outcome_status(other),
            };
            self.status = Some(status);
            self.job = None;
            self.parent = None;
        }
    }

    pub(crate) fn abort_for_close(&mut self) {
        self.abort(CancelReason::ParentClosed);
    }

    fn abort(&mut self, reason: CancelReason) {
        if self.has_admitted_inflight() {
            self.spool.cancel(reason);
            self.spool.settle();
        }
        self.job = None;
        self.parent = None;
    }

    pub(crate) fn render_failed(&mut self, generation: u64, _error: Option<&PrintRenderError>) {
        if self.current_generation() == Some(generation) && !self.has_admitted_inflight() {
            self.status = Some(PrintStatus::Failed);
            self.job = None;
        }
    }

    pub(crate) fn dismiss_status(&mut self) {
        self.status = None;
    }
}

#[must_use]
fn build_request(
    document: OwnedFd,
    title: &str,
    parent: enzui_core::portal::parent::ParentHandle,
) -> PrintRequest {
    PrintRequest::with_dialog(document, PrintFormat::Pdf)
        .title(title.to_owned())
        .parent(parent)
}

impl Drop for PrintState {
    fn drop(&mut self) {
        self.abort(CancelReason::Application);
    }
}
