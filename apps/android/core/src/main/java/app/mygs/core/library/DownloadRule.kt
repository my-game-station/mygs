package app.mygs.core.library

/** What Download does with the selected copy. */
sealed interface DownloadAnswer {
 data object Start : DownloadAnswer
 data class Confirm(val host: String) : DownloadAnswer
 data object None : DownloadAnswer
}

/** The shared rule in core/download-rule.json: Download acts on the selected copy only. A receiver has no host of its own (viewer null), so it always confirms. */
fun downloadRule(viewer: String?, host: String, downloadable: Boolean): DownloadAnswer = when {
 !downloadable -> DownloadAnswer.None
 host == viewer -> DownloadAnswer.Start
 else -> DownloadAnswer.Confirm(host)
}

/** Not installed, on an online host, whose row lists `install` and names a store. */
fun Game.downloadable(online: (String) -> Boolean): Boolean =
 !installed && online(hostId) && "install" in installCapabilities && !store.isNullOrEmpty()

data class DownloadRule(val targets: List<Game>, val ask: Boolean)

/** The phone's caller (GameScreen): the downloadable copies among [copies], the viewer's first. */
fun downloadTargets(viewer: String?, copies: List<Game>, online: (String) -> Boolean): DownloadRule {
 val (own, paired) = copies.filter { it.downloadable(online) }.partition { it.hostId == viewer }
 val targets = own + paired
 return DownloadRule(targets, !(targets.size == 1 && targets[0].hostId == viewer))
}
