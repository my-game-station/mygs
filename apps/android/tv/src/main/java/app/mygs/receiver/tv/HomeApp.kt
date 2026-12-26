package app.mygs.receiver.tv

import app.mygs.receiver.BuildConfig

/**
 * True in MyGS TV as the TV's home screen. This is the only difference between the two apps, so a change
 * to a screen reaches both. With it come the Apps and Inputs rows, the Home button, Back staying on Home, other apps'
 * notifications, the screensaver and Turn off after, Settings › Home and the entry for Android's own settings.
 * `HomeAppTest` names the files that may read it.
 */
internal const val HOME_APP=BuildConfig.LAUNCHER
