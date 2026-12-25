package app.mygs.core.library

// The Downloads page's rules, ported from the desktop's jobs.ts (groupJobs, jobRowView, finishedParts, toolKind) for the
// jobs a paired host sends a TV or a phone.

/** The desktop's three sections: running or stopped jobs by queue order, queued ones, then finished ones newest first. */
data class DownloadSections(val now: List<JobRow>, val queued: List<JobRow>, val finished: List<JobRow>)

fun downloadSections(rows: List<JobRow>) = DownloadSections(
    rows.filter { !it.job.isFinished() && it.job.state != "queued" }.sortedBy { it.job.order },
    rows.filter { it.job.state == "queued" }.sortedBy { it.job.order },
    rows.filter { it.job.isFinished() }.sortedByDescending { it.job.updated },
)

enum class Outcome { DONE, FAILED, CANCELLED }

/** How a finished job ended, its word and a detail (size or reason). */
data class FinishedParts(val outcome: Outcome, val word: String, val detail: String)

private val DONE_WORDS = mapOf(
    "download" to "Installed", "update" to "Updated", "verify" to "Verified", "repair" to "Repaired",
    "tool_install" to "Installed", "extension-install" to "Installed",
)

fun finishedParts(row: JobRow): FinishedParts {
    val job = row.job
    return when (job.state) {
        "failed" -> {
            // The reason is the host's word without paths ([jobRows]); what was fetched before it stopped follows.
            val reason = if (job.lastErrorCode == "update-required") "Update required" else row.detail.orEmpty()
            val got = job.done?.takeIf { job.kind != "extension" }?.let(::sizeText).orEmpty()
            FinishedParts(Outcome.FAILED, "Failed", listOf(reason, got).filter { it.isNotEmpty() }.distinct().joinToString(" · "))
        }
        "cancelled" -> FinishedParts(Outcome.CANCELLED, "Cancelled", "")
        else -> {
            val bytes = (job.total ?: job.done)?.takeIf { job.kind in SIZED }
            FinishedParts(Outcome.DONE, DONE_WORDS[job.kind] ?: "Completed", bytes?.let(::sizeText).orEmpty())
        }
    }
}
private val SIZED = setOf("download", "update", "tool_install")

/** When a finished job ended, as the desktop's `ago`: Just now, 5 min ago, 3 h ago, Yesterday, then the date. */
fun agoText(updatedSeconds: Double, nowMs: Long, zone: java.util.TimeZone = java.util.TimeZone.getDefault()): String {
    val at = (updatedSeconds * 1000).toLong()
    val elapsed = maxOf(0L, nowMs - at)
    val yesterday = java.util.Calendar.getInstance(zone).apply {
        timeInMillis = nowMs
        set(java.util.Calendar.HOUR_OF_DAY, 0); set(java.util.Calendar.MINUTE, 0)
        set(java.util.Calendar.SECOND, 0); set(java.util.Calendar.MILLISECOND, 0)
        add(java.util.Calendar.DAY_OF_MONTH, -1)
    }.timeInMillis
    return when {
        elapsed < 60_000 -> "Just now"
        elapsed < 3_600_000 -> "${elapsed / 60_000} min ago"
        elapsed < 86_400_000 -> "${elapsed / 3_600_000} h ago"
        at >= yesterday -> "Yesterday"
        else -> java.text.SimpleDateFormat("d MMM", java.util.Locale.getDefault()).apply { timeZone = zone }.format(java.util.Date(at))
    }
}

/** Time left as the desktop's `formatEta`. */
fun etaText(seconds: Long?): String {
    if (seconds == null || seconds < 0) return ""
    if (seconds < 60) return "$seconds s left"
    val minutes = (seconds + 59) / 60
    if (minutes < 60) return "$minutes min left"
    val hours = minutes / 60
    val rest = minutes % 60
    return if (rest > 0) "$hours h $rest min left" else "$hours h left"
}

fun speedText(rate: Long?) = rate?.takeIf { it > 0 }?.let { "${sizeText(it)}/s" }.orEmpty()

/** The desktop header's status line: the total speed and the running count, or that nothing runs. */
fun summaryLine(rows: List<JobRow>): String {
    val running = rows.filter { it.job.state == "running" }
    if (running.isEmpty()) return "No active downloads"
    val speed = speedText(running.sumOf { it.job.rate ?: 0L })
    return listOf(speed, "${running.size} active").filter { it.isNotEmpty() }.joinToString(" · ")
}

/**
 * The library game a job installs, for its cover (the desktop's `gameForJob`): on the job's host first; when that
 * library lacks it (a first download), the same game's copy on another host, by store id, then by title.
 */
fun jobGame(job: GameJob, games: List<Game>, elsewhere: List<Game> = emptyList()): Game? {
    if (job.kind == "tool_install" || job.kind == "extension-install") return null
    return games.firstOrNull { jobMatches(job, it) } ?: elsewhere.firstOrNull { jobMatches(job, it) }
        ?: job.title?.trim()?.takeIf { it.isNotEmpty() }?.let { t -> elsewhere.firstOrNull { it.name.equals(t, ignoreCase = true) } }
}

/** The extension an install job fetches, as the id an emulator's logo has: the host titles it "<name> <version>" (extension_jobs.rs). */
fun installedExtension(job: GameJob): String =
    job.title.orEmpty().trim().substringBeforeLast(' ').lowercase().filter { it.isLetterOrDigit() }

enum class ToolArt { UMU, PROTON, RUNTIME }

/** The tool's cover, as the desktop's `toolKind`; the job has no release payload, so it is read from the title. */
fun toolArt(job: GameJob): ToolArt? {
    if (job.kind != "tool_install") return null
    val title = job.title.orEmpty().trim().lowercase()
    return when {
        title.startsWith("umu") -> ToolArt.UMU
        "proton" in title -> ToolArt.PROTON
        "runtime" in title || title.startsWith("steamrt") -> ToolArt.RUNTIME
        else -> null
    }
}

data class JobRow(
    val hostId: String,
    val job: GameJob,
    val title: String,
    val word: String,
    val detail: String?,
    val fraction: Float?,
)

/**
 * Host keys keep records separate even when two hosts use the same job id or name. [tidy], for MyGS Launcher and the phone:
 * one line per finished game, tools by what they are, a completed job's size once.
 */
fun jobRows(
    hosts: List<Pair<String, List<GameJob>>>,
    tidy: Boolean,
): List<JobRow> =
    hosts.flatMap { (hostId, jobs) ->
        jobs.filter { it.id.isNotEmpty() && (it.category == "downloads" || it.category == "background") }
            .distinctBy { it.id }
            .sortedWith(compareBy<GameJob> { it.isFinished() }.thenBy { it.order })
            .let { list ->
                if (!tidy) return@let list
                // A game finished twice (a download, then a verify) shows once: its newest finished job.
                val newest = list.filter { it.isFinished() }.groupBy { it.finishedKey() }
                    .mapValues { (_, same) -> same.maxBy { it.updated } }
                list.filter { !it.isFinished() || newest[it.finishedKey()] === it }
            }
            .map { job ->
                val status = job.status.takeUnless { JOB_PATH.containsMatchIn(it) }.orEmpty()
                val stage = job.stage?.takeUnless { JOB_PATH.containsMatchIn(it.word) }
                val word = coverStatus(job.copy(status = status, stage = stage)).label.ifEmpty { "Waiting" }
                val detail = uninstallFailure(job) ?: if (job.state == "failed") {
                    status.takeIf { job.lastErrorCode != "update-required" && it.isNotBlank() && it != word }
                } else job.progressDetail(tidy)
                val title = job.displayTitle?.let { if (tidy) friendlyJobTitle(job.kind, it) else it } ?: "Job"
                JobRow(hostId, job, title, word, detail, job.fraction)
            }
    }

// By title: the same game finished from two stores or game ids still reads as one line in a history.
private fun GameJob.finishedKey() = displayTitle ?: id

/** How often Downloads reads jobs; its bars glide over one read. */
const val JOBS_READ_MS = 2000L

// Match the desktop's suppression of host paths in job status text.
internal val JOB_PATH = Regex("""(?:^|[\s"'(:=])~?/[\w.-]""")

/**
 * [jobRows] tidy: a runtime, tool or emulator job by what it is, not its raw name and version ("steamrt4 4.0.20261110"
 * reads "Steam Runtime 4", "umu 1.4.4" "Compatibility tool", "KytyPS5 0.7.0" "KytyPS5"). The job record has
 * no release payload, so the name is read from the title.
 */
fun friendlyJobTitle(kind: String, title: String): String {
    if (kind != "tool_install" && kind != "extension-install") return title
    STEAM_RUNTIME.find(title)?.let { return "Steam Runtime ${it.groupValues[1]}" }
    if (kind == "tool_install" && title.trim().startsWith("umu", ignoreCase = true)) return "Compatibility tool"
    return title.replace(TRAILING_VERSION, "").ifBlank { title }
}
private val STEAM_RUNTIME = Regex("^\\s*steamrt(\\d+)\\b", RegexOption.IGNORE_CASE)
private val TRAILING_VERSION = Regex("\\s+v?\\d+(\\.\\d+)*\\S*\\s*$")

private fun GameJob.progressDetail(tidy: Boolean): String? {
    val amount = done ?: return null
    val unit = stage?.unit ?: "bytes".takeIf { isDownloadTransfer() && kind != "extension" }
    fun format(value: Long) = if (unit == "bytes") sizeText(value).ifEmpty { "0 bytes" } else value.toString()
    // Tidy: a completed job reads its size once ("Completed · 167 MB"), never "1 MB of 1 MB".
    val quantity = if (tidy && state == "completed") format(maxOf(amount, total ?: 0))
        else total?.takeIf { it > 0 }?.let { "${format(amount)} of ${format(it)}" } ?: format(amount)
    return when (unit) {
        "bytes", null, "" -> quantity
        else -> "$quantity $unit"
    }
}
