package app.mygs.receiver.tv

import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.media.tv.TvContract
import android.net.Uri
import app.mygs.core.launch.HomeEntry
import app.mygs.receiver.R
import app.mygs.core.launch.LinkKey

/**
 * The TV home screen's MyGS row (a preview channel with the recent games) and Watch Next, written through
 * TvContract after each session. Each program opens its game's `mygs://play` link in [TvActivity]. A TV without
 * the TV provider (or a launcher that ignores channels) just shows nothing.
 */
object HomeChannel {
 private const val PREFS="home_channel"
 private const val CHANNEL="channel_id"

 /** Rewrites the channel's programs as [entries]; [played] (the game a session just ended on) goes to Watch Next. */
 fun refresh(context:Context,entries:List<HomeEntry>,played:HomeEntry?,now:Long=System.currentTimeMillis()){
  runCatching{
   val channel=channel(context)?:return
   val resolver=context.contentResolver
   resolver.query(TvContract.buildPreviewProgramsUriForChannel(channel),arrayOf(TvContract.PreviewPrograms._ID),null,null,null)?.use{c->
    while(c.moveToNext())resolver.delete(TvContract.buildPreviewProgramUri(c.getLong(0)),null,null)
   }
   entries.forEachIndexed{i,e->
    resolver.insert(TvContract.PreviewPrograms.CONTENT_URI,program(context,e).apply{
     put(TvContract.PreviewPrograms.COLUMN_CHANNEL_ID,channel)
     put(TvContract.PreviewPrograms.COLUMN_WEIGHT,entries.size-i)
    })
   }
   if(played!=null)watchNext(context,played,now)
  }
 }

 /** Programs written before links carried this install's key get it, so they keep opening; only the intent changes. */
 fun sign(context:Context){
  runCatching{
   val key=LinkKey.of(context).value
   val resolver=context.contentResolver
   fun fix(rows:Uri,row:(Long)->Uri,id:String,column:String){
    resolver.query(rows,arrayOf(id,column),null,null,null)?.use{c->
     while(c.moveToNext()){
      val old=c.getString(1)?.let{runCatching{Intent.parseUri(it,Intent.URI_INTENT_SCHEME)}.getOrNull()}?:continue
      if(old.getStringExtra(LinkKey.EXTRA)==key)continue
      resolver.update(row(c.getLong(0)),ContentValues().apply{put(column,old.setClass(context,TvActivity::class.java).putExtra(LinkKey.EXTRA,key).toUri(Intent.URI_INTENT_SCHEME))},null,null)
     }
    }
   }
   // The provider returns only this app's rows.
   context.getSharedPreferences(PREFS,Context.MODE_PRIVATE).getLong(CHANNEL,-1).takeIf{it>=0}?.let{
    fix(TvContract.buildPreviewProgramsUriForChannel(it),TvContract::buildPreviewProgramUri,TvContract.PreviewPrograms._ID,TvContract.PreviewPrograms.COLUMN_INTENT_URI)
   }
   fix(TvContract.WatchNextPrograms.CONTENT_URI,TvContract::buildWatchNextProgramUri,TvContract.WatchNextPrograms._ID,TvContract.WatchNextPrograms.COLUMN_INTENT_URI)
  }
 }

 private fun watchNext(context:Context,e:HomeEntry,now:Long){
  val resolver=context.contentResolver
  // One Watch Next row per game: the old one for this game goes first.
  resolver.query(TvContract.WatchNextPrograms.CONTENT_URI,arrayOf(TvContract.WatchNextPrograms._ID,TvContract.WatchNextPrograms.COLUMN_INTERNAL_PROVIDER_ID),null,null,null)?.use{c->
   while(c.moveToNext())if(c.getString(1)==e.link.key)resolver.delete(TvContract.buildWatchNextProgramUri(c.getLong(0)),null,null)
  }
  resolver.insert(TvContract.WatchNextPrograms.CONTENT_URI,program(context,e).apply{
   put(TvContract.WatchNextPrograms.COLUMN_WATCH_NEXT_TYPE,TvContract.WatchNextPrograms.WATCH_NEXT_TYPE_CONTINUE)
   put(TvContract.WatchNextPrograms.COLUMN_LAST_ENGAGEMENT_TIME_UTC_MILLIS,now)
  })
 }

 private fun program(context:Context,e:HomeEntry)=ContentValues().apply{
  // The provider's game type (12), which the platform class does not name.
  put(TvContract.PreviewPrograms.COLUMN_TYPE,12)
  put(TvContract.PreviewPrograms.COLUMN_TITLE,e.name)
  // shortcut: the app banner stands for every game, since covers come over the host's QUIC API and the launcher cannot read them; upgrade by caching covers in a FileProvider.
  put(TvContract.PreviewPrograms.COLUMN_POSTER_ART_URI,"android.resource://${context.packageName}/${R.drawable.tv_banner}")
  put(TvContract.PreviewPrograms.COLUMN_POSTER_ART_ASPECT_RATIO,TvContract.PreviewPrograms.ASPECT_RATIO_16_9)
  put(TvContract.PreviewPrograms.COLUMN_INTENT_URI,intent(context,e).toUri(Intent.URI_INTENT_SCHEME))
  put(TvContract.PreviewPrograms.COLUMN_INTERNAL_PROVIDER_ID,e.link.key)
 }

 private fun intent(context:Context,e:HomeEntry)=Intent(Intent.ACTION_VIEW,Uri.parse(e.link.uri())).setClass(context,TvActivity::class.java)
  .putExtra(LinkKey.EXTRA,LinkKey.of(context).value)

 /** The MyGS channel, made (and offered to the home screen) the first time. */
 private fun channel(context:Context):Long? {
  val prefs=context.getSharedPreferences(PREFS,Context.MODE_PRIVATE)
  val resolver=context.contentResolver
  val known=prefs.getLong(CHANNEL,-1)
  if(known>=0&&resolver.query(TvContract.buildChannelUri(known),arrayOf(TvContract.Channels._ID),null,null,null)?.use{it.moveToFirst()}==true)return known
  val values=ContentValues().apply{
   put(TvContract.Channels.COLUMN_TYPE,TvContract.Channels.TYPE_PREVIEW)
   put(TvContract.Channels.COLUMN_DISPLAY_NAME,"MyGS")
   put(TvContract.Channels.COLUMN_APP_LINK_INTENT_URI,Intent(context,TvActivity::class.java).toUri(Intent.URI_INTENT_SCHEME))
  }
  val id=resolver.insert(TvContract.Channels.CONTENT_URI,values)?.let(ContentUris::parseId)?:return null
  prefs.edit().putLong(CHANNEL,id).apply()
  runCatching{
   BitmapFactory.decodeResource(context.resources,R.drawable.tv_icon)?.let{logo->
    resolver.openOutputStream(TvContract.buildChannelLogoUri(id))?.use{logo.compress(android.graphics.Bitmap.CompressFormat.PNG,100,it)}
   }
  }
  // The first channel shows without asking; later ones are only offered.
  runCatching{TvContract.requestChannelBrowsable(context,id)}
  return id
 }
}
