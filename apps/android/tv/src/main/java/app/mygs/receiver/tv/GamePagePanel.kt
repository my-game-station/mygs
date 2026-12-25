package app.mygs.receiver.tv

import app.mygs.core.panel.GamePanelData
import app.mygs.core.panel.pageFeature
import app.mygs.ui.Cue
import app.mygs.core.emulator.ExtensionPane as MygsExtensionPane

/** The TV's page panel for one copy, on the app's model and UI thread. */
fun GamePanelData(app: TvApp, locale: String) = GamePanelData(app.model::pageFeature, app.model::submit, app.ui.post,
    { app.ui.cue(Cue.ERROR) }, app.model::refresh, app.pageReads, locale)

/** The TV's Extensions pane: slider saves wait for a pause on the main thread. */
fun ExtensionPane(app: TvApp) = MygsExtensionPane(app.model::pageFeature, app.model::submit, app.ui.post,
    { app.ui.cue(Cue.ERROR) }, { ms, run -> mainHandler.postDelayed({ run() }, ms) })

private val mainHandler by lazy { android.os.Handler(android.os.Looper.getMainLooper()) }
