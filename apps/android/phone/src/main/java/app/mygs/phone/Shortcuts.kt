package app.mygs.phone

import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import app.mygs.core.launch.HomeEntry
import app.mygs.core.launch.LinkKey

/** Launcher shortcuts per game: each opens its `mygs://play` link in [PhoneActivity] (LaunchLink). */
object Shortcuts {
 /** Pinned and recent ones have their own ids, so a recent push never replaces a pinned shortcut's cover. */
 private fun build(context:Context,e:HomeEntry,id:String,icon:IconCompat)=ShortcutInfoCompat.Builder(context,id)
  .setShortLabel(e.name).setLongLabel(e.name).setIcon(icon).setRank(0)
  .setIntent(Intent(Intent.ACTION_VIEW,Uri.parse(e.link.uri())).setClass(context,PhoneActivity::class.java).putExtra(LinkKey.EXTRA,LinkKey.of(context).value)).build()

 /** Shortcuts made before links carried the key (or by an install before this one) get it, so they keep opening. */
 fun sign(context:Context){
  runCatching{
   val key=LinkKey.of(context).value
   val stale=ShortcutManagerCompat.getShortcuts(context,ShortcutManagerCompat.FLAG_MATCH_PINNED or ShortcutManagerCompat.FLAG_MATCH_DYNAMIC)
    .filter{it.intent.getStringExtra(LinkKey.EXTRA)!=key}
   // Only the intent changes: the launcher keeps each shortcut's label and cover.
   if(stale.isNotEmpty())ShortcutManagerCompat.updateShortcuts(context,stale.map{ShortcutInfoCompat.Builder(context,it.id).setShortLabel(it.shortLabel).setIntent(Intent(it.intent).putExtra(LinkKey.EXTRA,key)).build()})
  }
 }

 /** A session ended: the game leads the recent shortcuts (the launcher keeps as many as it shows). */
 fun played(context:Context,e:HomeEntry){
  runCatching{ShortcutManagerCompat.pushDynamicShortcut(context,build(context,e,"recent:${e.link.key}",IconCompat.createWithResource(context,R.drawable.phone_icon)))}
 }
}
