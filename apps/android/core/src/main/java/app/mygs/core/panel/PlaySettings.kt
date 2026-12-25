package app.mygs.core.panel

import app.mygs.core.pads.FAMILY_NAMES
import app.mygs.core.settings.*
import app.mygs.core.stream.*
import app.mygs.receiver.DecodeSupport
import org.json.JSONObject
import kotlin.math.roundToInt
import app.mygs.core.library.Game

// The play overlay's model, shared by the TV and the phone: tabs, one flat
// row list per tab, the rows of its Advanced page, and for each row when a change applies. The
// rows are the Settings rows (core/settings/Pages.kt) and a row is Advanced here exactly where it
// is in Settings ([RowGroup.advanced]), so Settings and the overlay never drift.

/** When a change made while a game runs takes effect. The overlay shows no heading for it. */
enum class Applies{
 /** At once: a live change on the host, or this device's own state. */
 NOW,
 /** When the overlay closes: the stream attaches again and this device's playback is built again; the game keeps running. */
 RECONNECT,
 /** Saved at once and used by the next start of the game; the overlay offers to restart it. */
 RESTART,
}

enum class PlayTab(val label:String){
 PICTURE("Picture"),STREAM("Stream"),SOUND("Sound"),CONTROLS("Controls"),INFO("Info"),
 /** Last, at the bottom of the rail: Restart game and Close game. Never the tab the overlay reopens on. */
 LEAVE("Leave");
 companion object {
  /** The rail from top to bottom: as declared on the TV; the phone keeps Controls first. */
  fun order(phone:Boolean)=if(phone)listOf(CONTROLS)+entries.filter{it!=CONTROLS} else entries.toList()
 }
}

/** The words of the restart prompt and its row status, the same on the TV and the phone. */
object RestartWords {
 const val TITLE="Restart game to apply?"
 const val WARNING="Unsaved progress may be lost."
 const val RESTART="Restart"
 const val LATER="Later"
 /** On a row whose saved value the running game does not use yet. */
 const val STATUS="After restart"
 /** The Leave tab's action above Close game. */
 const val RESTART_GAME="Restart game"
}

/**
 * One row of the overlay: the Settings row it draws ([spec]), when its change applies, and whether it sits on the
 * tab's Advanced page. [restartKey] names the value only a start of the game takes up ([restartValues]); null where
 * no change of this row needs one. [liveKey] is the host's key of a row changed live: [StreamPlayer.live] holds its
 * pending mark and its failure. [game]: the value is the game's own ([GameStreamSettings.ROWS]). [note] is the line under a
 * row that has nothing else to say.
 */
class PlayRow(val spec:RowSpec,val applies:Applies,val advanced:Boolean=false,val restartKey:String?=null,val liveKey:String?=null,val game:Boolean=false,val note:String?=null){
 val key get()=spec.key
 val title get()=spec.info.title
}

/**
 * What the rows are built from. [settings] is this device's Settings; [game] the game's values: its per-game view
 * ([GameStreamSettings.forGame]) on the TV and the phone, [settings] itself where no game's are kept. The TV ([phone] false) classes
 * Resolution, Frame rate, HDR and the upscaling rows by the host's paired game [page] and hides what the page does
 * not support (all of them until the page arrives); the phone keeps their Settings rows. [hz] is the phone screen's
 * refresh rates. [keyboard] and [paste] open the soft keyboard and type the clipboard: null leaves the row out.
 * [microphone] runs after the Microphone switch changes, for the app to ask for the permission.
 */
class PlayContext(
 val player:StreamPlayer,
 val settings:ClientSettings,
 val support:DecodeSupport?,
 val game:ClientSettings=settings,
 val phone:Boolean=false,
 val hz:List<Float> =emptyList(),
 val page:Page?=null,
 /** The Controls tab's Guide button: closes the overlay and taps Guide to the game. Null shows no row (the phone has its own). */
 val guide:(()->Unit)?=null,
 val keyboard:(()->Unit)?=null,
 val paste:(()->Unit)?=null,
 val microphone:(Boolean)->Unit={},
 /** The game's Virtual controller ([HostGameValues.padChoice]): null shows no row. */
 val pad:PadChoice?=null,
 /** The game's controller layout ([HostGameValues.layoutChoice]): null shows no row. */
 val layout:LayoutChoice?=null,
){
 val device get()=if(phone)"phone" else "TV"
}

/** A game's Virtual controller as its host keeps it, and the change sent to that host. */
class PadChoice(val value:String,val automatic:String?=null,val change:(String)->Unit)
/** [copy]'s Virtual controller once its host answered, else null. */
fun HostGameValues.padChoice(copy:Game?)=copy?.let{g->controllerType(g)?.let{v->PadChoice(v,automaticType(g)){changeControllerType(g,it)}}}

/** A game's controller layout as its host keeps it, and the change sent to that host for every pad. */
class LayoutChoice(val layouts:GameLayouts,val change:(String?)->Unit)
/** [copy]'s layouts once its host answered, else null. */
fun HostGameValues.layoutChoice(copy:Game?)=copy?.let{g->layouts(g)?.let{l->LayoutChoice(l){changeLayout(g,it)}}}
/** The Controls row of a game's layout: Default, then the game's layouts by name. Picking one; editing is on the desktop. */
const val LAYOUT_ROW="game:layout"
fun layoutChoices(l:GameLayouts)=listOf(Choice("","Default"))+l.names.map{(id,name)->Choice(id,name)}

/** The Controls row of a game's Virtual controller: one value on its host for every device, switched live. */
const val PAD_ROW="game:virtual_pad"
val PAD_CHOICES=listOf(Choice("auto","Automatic"),Choice("xbox","Xbox"),Choice("xbox_360","Xbox 360"),Choice("dualsense","DualSense"),Choice("dualshock4","DualShock 4"))
/** [PAD_CHOICES] with Automatic naming the kind it picks when the game's list decides: "Automatic (Xbox 360)". */
fun padChoices(automatic:String?):List<Choice<String>> {
 val named=(if(automatic=="switch_pro")FAMILY_NAMES[automatic] else PAD_CHOICES.firstOrNull{it.value==automatic&&it.value!="auto"}?.label)?:return PAD_CHOICES
 return PAD_CHOICES.map{if(it.value=="auto")Choice("auto","${it.label} ($named)") else it}
}

/**
 * [tab]'s rows in order: its main rows, then those of its Advanced page ([PlayRow.advanced]). A row is there only
 * where the setting exists on this device. Leave holds no row: its actions are [StreamPlayer.restartGame] (while
 * [StreamPlayer.canRestart]) and [StreamPlayer.closeGame]. A device that only watches gets its own display rows and
 * nothing that reconnects, restarts or changes the other device's game.
 */
fun playRows(tab:PlayTab,c:PlayContext):List<PlayRow> {
 val b=RowBuilder(c)
 val rows=when(tab){
  PlayTab.PICTURE->b.picture()
  PlayTab.STREAM->b.stream()
  PlayTab.SOUND->b.sound()
  PlayTab.CONTROLS->b.controls()
  PlayTab.INFO->b.info()
  PlayTab.LEAVE->emptyList()
 }.sortedBy{it.advanced}
 return if(c.player.watching)rows.filter{it.key in VIEWER_ROWS} else rows
}
/** Every tab's rows. */
fun playRows(c:PlayContext):List<PlayRow> =PlayTab.entries.flatMap{playRows(it,c)}

/**
 * [tab]'s rows a game keeps of its own ([PlayRow.game]): the game page's More menu draws these, built from the
 * overlay's own rows with a [PlayContext] made while the game is not playing, so the two lists never drift.
 */
fun gameSettingsRows(tab:PlayTab,c:PlayContext):List<PlayRow> =playRows(tab,c).filter{it.game}
/** The tabs with a row a game keeps of its own, in the overlay's order for the device. */
fun gameSettingsTabs(c:PlayContext):List<PlayTab> =PlayTab.order(c.phone).filter{gameSettingsRows(it,c).isNotEmpty()}

/** The rows whose saved value the running game does not use yet: each shows [RestartWords.STATUS]. */
fun pendingRestart(c:PlayContext,rows:List<PlayRow> =playRows(c)):List<PlayRow> {
 val keys=c.player.restart?.rows(restartValues(c.game),rows.mapNotNull{it.restartKey},sameStart(c))?.toSet().orEmpty()
 return rows.filter{it.restartKey in keys}
}
/**
 * The rows the close prompt names on one line; empty shows no
 * prompt: nothing is pending, nothing changed since Later, or this device may not restart the game.
 */
fun restartPrompt(c:PlayContext,rows:List<PlayRow> =playRows(c)):List<PlayRow> {
 if(!c.player.canRestart)return emptyList()
 val keys=c.player.restart?.prompt(restartValues(c.game),rows.mapNotNull{it.restartKey},sameStart(c)).orEmpty()
 return keys.mapNotNull{k->rows.firstOrNull{it.restartKey==k}}
}
/** Later was chosen: the prompt stays away until another restart value changes. */
fun restartLater(c:PlayContext,rows:List<PlayRow> =playRows(c)){c.player.restart?.later(restartValues(c.game),rows.mapNotNull{it.restartKey},sameStart(c))}

/**
 * A row put back to what the game runs with owes no restart, though it stores another form: Frame rate 0 is 60; on
 * the phone a height is the one this screen takes up; on the TV a size cap the game started with is the size it runs at.
 */
private fun sameStart(c:PlayContext)=PendingRestart.Same{key,saved,started->saved==started||when(key){
 "picture:fps"->rateOf(saved)==rateOf(started)
 "picture:resolution"->if(c.phone)saved is Int&&started is Int&&ClientSettings.resolution(saved,c.support?.maxHeight)==ClientSettings.resolution(started,c.support?.maxHeight)
  else started is Int&&saved is String&&c.player.facts?.let{"${it.width}x${it.height}"}==saved
 else->false
}}

private fun rateOf(v:Any?)=(v as? Int)?.takeIf{it!=0}?:RegistryDefaults.FPS

/** Under Resolution where the game, not MyGS, sets the size of a running stream. */
const val GAME_SIZE_NOTE="Change it in the game's video settings"

/** "Frame rate (43)": the row's title, then the frame rate this device presents now; the title alone until one is measured. */
fun withNow(title:String,now:Int?)=if(now==null)title else "$title ($now)"
/**
 * [this] with the rate presented [now] beside its title. The value and the list keep the cap alone.
 * shortcut: the title is no longer a catalogue entry while a rate shows, so it is not translated; give the row a title suffix when this is built.
 */
@Suppress("UNCHECKED_CAST")
fun RowSpec.showingNow(now:Int?):RowSpec{
 if(now==null)return this
 val titled=SettingInfo(withNow(info.title,now),info.text,info.facts)
 return when(this){
  is RowSpec.Pick<*>->(this as RowSpec.Pick<Any?>).let{p->RowSpec.Pick(key,titled,p.choices,p.value,p.change).also{it.reselect=p.reselect}}
  is RowSpec.Link->RowSpec.Link(key,titled,value,emulator,open)
  else->this
 }
}

/** The line under a row, or null: a live change on its way, why one failed, [RestartWords.STATUS] for a row of [pending] ([pendingRestart]), else its [PlayRow.note]. */
fun PlayRow.status(c:PlayContext,pending:List<PlayRow>):String? {
 val live=c.player.live
 if(liveKey!=null&&live?.isPending(liveKey)==true)return "Applying"
 liveKey?.let{live?.failureFor(it)}?.let{return it.hint}
 return RestartWords.STATUS.takeIf{restartKey!=null&&pending.any{it.restartKey==restartKey}}?:note
}

/** [this] with [after] run once a change is saved. A Link has no change. */
@Suppress("UNCHECKED_CAST")
fun RowSpec.then(after:(Any?)->Unit):RowSpec=when(this){
 is RowSpec.Toggle->RowSpec.Toggle(key,info,value){change(it);after(it)}
 is RowSpec.Pick<*>->(this as RowSpec.Pick<Any?>).let{p->RowSpec.Pick(key,info,p.choices,p.value){p.change(it);after(it)}.also{it.reselect=p.reselect}}
 is RowSpec.Slider->RowSpec.Slider(key,info,value,range,{change(it);after(it)},format)
 is RowSpec.Entry->RowSpec.Entry(key,info,value,fields,{v->save(v).also{if(it==null)after(v)}},clear?.let{c->{c();after(null)}})
 is RowSpec.Link,is RowSpec.Locked->this
}
/** The same change made on [other], the same row over another [ClientSettings] object holding the same stored value. */
@Suppress("UNCHECKED_CAST")
private fun RowSpec.mirror(other:RowSpec?):RowSpec=if(other==null||other is RowSpec.Entry||other is RowSpec.Link||other is RowSpec.Locked)this else then{v->when(other){
 is RowSpec.Toggle->other.change(v as Boolean)
 is RowSpec.Pick<*>->(other as RowSpec.Pick<Any?>).change(v)
 is RowSpec.Slider->other.change(v as Int)
 else->Unit
}}

/** The host's key of the running stream's codec (live-format-v1). */
const val LIVE_CODEC_KEY="streaming.video_codec"

/** Applied at once: the play screen follows the saved value, or the row's own change sets the player. */
private val NOW_ROWS=setOf(
 "streaming:frame_pacing","streaming:match_refresh","app:picture_fit",
 "app:stats","app:stats_position","streaming:stats_overlay",
 "app:capture_mouse","app:swap_face_buttons","app:deadzone","app:touch_mode","app:touch_sensitivity",
 "streaming:microphone",
)
/** What a device that only watches may change: how it shows the picture and the figures over it. */
private val VIEWER_ROWS=setOf("streaming:frame_pacing","streaming:match_refresh","app:picture_fit","app:stats","app:stats_position","streaming:stats_overlay")
private fun <T> List<Choice<T>>.including(current:Choice<T>)=if(any{it.value==current.value})this else listOf(current)+this
private fun resolutionLabel(value:String)=value.replace("x"," × ")
private const val FOLLOW_LABEL="Follow the game"
private const val CURRENT_LABEL="Current screen"
/** The sizes offered where the host's page lists none. */
private val FIXED_SIZES=listOf("1280x720","1920x1080","2560x1440","3840x2160")

private class RowBuilder(val c:PlayContext){
 private val player=c.player
 private val live=player.live
 private val liveAvailable=live?.liveAvailable==true
 private val split=c.game!==c.settings
 private val ownGroups=groupsOf(c.game)
 private val own=ownGroups.flatMap{it.all}.associateBy{it.key}
 private val shared=if(split)groupsOf(c.settings).flatMap{it.all}.associateBy{it.key} else own
 /** Advanced here is Advanced in Settings. */
 private val advancedKeys=ownGroups.flatMap{it.advanced}.map{it.key}.toSet()
 private val restartKeys=restartValues(c.game).keys

 /** This stream plays on Auto: no codec was saved for it and none picked during it. */
 private fun onAuto()=((live?.confirmed?.get(LIVE_CODEC_KEY) as? String)?:c.game.codec)=="auto"
 /** What Auto names: the running stream's codec while Auto chose it, else the last one it chose. */
 private fun autoCodec()=player.facts?.codec?.takeIf{onAuto()}?:c.game.lastCodec
 private fun groupsOf(s:ClientSettings):List<RowGroup> {
  val sup=c.support
  val picture=if(!c.phone)pictureRows(s,sup,c.device) else {
   val upTo=sup?.maxFps?.let{f->c.hz.maxOrNull()?.roundToInt()?.let{minOf(f,it)}?:f}
   phonePictureRows(s,sup,ClientSettings.frameRates(sup?.maxFps,c.hz),ClientSettings.frameRate(s.fps,sup?.maxFps,c.hz),upTo)
  }
  return picture+streamingRows(s,sup,c.device,autoCodec())+playingRows(s)+if(c.phone)phoneInputRows(s){} else emptyList()
 }
 /** The Settings row [key]: the playing game's own where the phone keeps it per game, else this device's, changed in both copies. */
 private fun spec(key:String):RowSpec? =if(!split||key in GameStreamSettings.ROWS)own[key] else shared[key]?.mirror(own[key])
 /** When the Settings row applies: as its "Takes effect" says, sooner where the play screen or the player follows the value. */
 private fun classOf(s:RowSpec)=when{
  s.key in NOW_ROWS->Applies.NOW
  NEXT_LAUNCH in s.info.facts->Applies.RESTART
  else->Applies.RECONNECT
 }
 private fun restartKey(key:String,applies:Applies)=key.takeIf{it in restartKeys&&(applies==Applies.RESTART||key=="streaming:audio")}
 private fun row(key:String,after:((Any?)->Unit)?=null):PlayRow? {
  val s=spec(key)?:return null
  val applies=classOf(s)
  return PlayRow(if(after==null)s else s.then(after),applies,key in advancedKeys,restartKey(key,applies),game=split&&key in GameStreamSettings.ROWS)
 }
 private fun rows(vararg keys:String)=keys.mapNotNull{row(it)}

 // ---- Picture ----
 private fun standard(key:String)=c.page?.standard?.get(key)?.takeUnless{it.level=="unsupported"}
 /** The host page's class of a picture row. Its "reconnect" is a restart here: a reattach keeps the launch's picture ([StreamSetup.forResume]). */
 private fun pageClass(key:String,support:PageSupport)=when{
  key=="display.hdr"||!liveAvailable->Applies.RESTART
  support.live=="live"&&support.applier=="source"->Applies.NOW
  else->Applies.RESTART
 }
 private fun infoOf(key:String,title:String)=own[key]?.info?:SettingInfo(title,"")
 private fun facts()=player.facts
 private fun playingSize()=(live?.confirmed?.get("display.resolution") as? String)?.takeIf{parseResolution(it)!=null}?:facts()?.let{"${it.width}x${it.height}"}

 /**
  * Resolution where the host's page does not change it live: the game sets its own size, so the row shows the size
  * this device receives now, cannot be changed and owes no restart.
  */
 private fun gameSized()=PlayRow(RowSpec.Link("picture:resolution",infoOf("picture:resolution","Resolution"),
  resolutionLabel(facts()?.let{"${it.width}x${it.height}"}.orEmpty())),Applies.RESTART,note=GAME_SIZE_NOTE)
 /** The phone keeps its Settings row until the page arrives, outside a stream, and where the page changes the size live. */
 private fun phoneResolution()=if(c.page!=null&&player.active&&standard("display.resolution")?.let{pageClass("display.resolution",it)}!=Applies.NOW)gameSized()
  else row("picture:resolution")?.let{r->if(followable())PlayRow(withFollow(r.spec),r.applies,r.advanced,r.restartKey,game=r.game) else r}
 /** More: the game's own Resolution may follow the game; Settings and a running stream's saved rows never offer it. */
 private fun followable()=split&&!player.active
 /** The phone's height row with Follow the game first: picking it keeps [FOLLOW_GAME] as the game's value. */
 @Suppress("UNCHECKED_CAST")
 private fun withFollow(spec:RowSpec):RowSpec{
  val p=spec as? RowSpec.Pick<Any?>?:return spec
  val s=c.game
  return RowSpec.Pick(p.key,p.info,listOf(Choice<Any?>(FOLLOW_GAME,FOLLOW_LABEL))+p.choices,if(s.followGame)FOLLOW_GAME else p.value){next->
   if(next==FOLLOW_GAME)s.changeExactResolution(FOLLOW_GAME) else p.change(next)}
 }
 /**
  * Resolution while the host follows the game's size (resolution-follow-v1, [StreamPlayer.resolution]): Follow the game,
  * the fixed sizes with this screen's marked (current screen), each applied live and kept by the host as this game's own on this device.
  * The choice shown is whose value decides now; the note says what the game renders and what streams.
  */
 private fun followResolution():PlayRow? {
  val st=player.resolution?.takeIf{player.active&&!player.watching&&liveAvailable}?:return null
  val fps=facts()?.fps
  val screen=screenSize(c.support)
  // Only what this screen really gets: the host keeps the height and the screen's shape.
  val sizes=(standard(RESOLUTION_KEY)?.values?.filterIsInstance<String>()?.takeIf{it.isNotEmpty()}?:FIXED_SIZES)
   .map{m->shapedForScreen(m,screen).let{if(it=="current")screenMode()?:it else it}}.distinct().filter{m->
   parseResolution(m)?.let{(w,h)->fps==null||player.supportsLiveMode(w,h,fps)}==true}
  val value=asScreen(shapedForScreen(when(st.mode){FOLLOW_GAME->FOLLOW_GAME;"settings"->registryValue(c.settings);else->registryValue(c.game)},screen))
  val choices=(listOf(Choice(FOLLOW_GAME,FOLLOW_LABEL))+screenChoices(sizes)).including(Choice(value,followLabel(value)))
  val spec=RowSpec.Pick("picture:resolution",infoOf("picture:resolution","Resolution"),choices,value){next->
   if(next!=value)player.applyLive(JSONObject().put(RESOLUTION_KEY,next))}
  return PlayRow(spec,Applies.NOW,liveKey=RESOLUTION_KEY,game=split,note=st.note)
 }
 private fun screenMode()=screenSize(c.support)?.let{(w,h)->"${w}x$h"}
 /** A size that is this device's screen as the host names it, "current". */
 private fun asScreen(v:String)=if(v==screenMode())"current" else v
 /**
  * [sizes] with the one equal to this device's screen marked (current screen) and kept as "current", the default;
  * a screen none equals is one more "current" entry of its own size.
  */
 private fun screenChoices(sizes:List<String>):List<Choice<String>> {
  val own=screenMode()
  val rows=sizes.map{if(it==own)Choice("current",resolutionLabel(it)+ClientSettings.CURRENT_SCREEN) else Choice(it,resolutionLabel(it))}
  return if(own==null||rows.any{it.value=="current"})rows else rows+Choice("current",resolutionLabel(own)+ClientSettings.CURRENT_SCREEN)
 }
 /** A saved Resolution as the host names it: Follow the game, "current" or a size. */
 private fun registryValue(s:ClientSettings)=if(s.followGame)FOLLOW_GAME else s.exactResolution?:s.resolution.takeIf{it>0}?.let{"${HostGameValues.width(it)}x$it"}?:"current"
 private fun followLabel(v:String)=when(v){FOLLOW_GAME->FOLLOW_LABEL;"current"->CURRENT_LABEL;else->resolutionLabel(v)}

 private fun tvResolution():PlayRow? {
  val key="display.resolution";val support=standard(key)?:return null
  // Outside a stream (the game page) the row is the saved setting, so More keeps it.
  val applies=pageClass(key,support);val live=applies==Applies.NOW&&player.active;val fixed=support.level=="fixed"
  if(!live&&player.active)return gameSized()
  val sizes=if(support.values.isEmpty())FIXED_SIZES
   else support.values.filterIsInstance<String>().map{m->if(m=="current")playingSize()?:m else m}.distinct()
  fun ok(mode:String)=parseResolution(mode)?.let{(w,h)->
   if(live)facts()?.let{player.supportsLiveMode(w,h,it.fps)}==true else c.support==null||(w<=c.support.maxWidth&&h<=c.support.maxHeight)}==true
  val choices=screenChoices(sizes.filter(::ok)).filter{it.value!="current"||ok(screenMode()!!)}
   .let{if(followable()&&!fixed)listOf(Choice(FOLLOW_GAME,FOLLOW_LABEL))+it else it}
  val s=c.game
  val value=when{
   live->playingSize()?.let(::asScreen)
   fixed->support.values.firstOrNull() as? String
   followable()&&s.followGame->FOLLOW_GAME
   else->s.exactResolution?.let(::asScreen)?:choices.firstOrNull{parseResolution(it.value)?.second==s.resolution}?.value
  }?:choices.firstOrNull{it.value=="current"}?.value?:choices.lastOrNull()?.value.orEmpty()
  val info=infoOf("picture:resolution","Resolution")
  val label=choices.firstOrNull{it.value==value}?.label?:followLabel(value)
  val spec=if(fixed||live&&facts()==null||choices.isEmpty())RowSpec.Link("picture:resolution",info,label)
   else RowSpec.Pick("picture:resolution",info,choices.including(Choice(value,label)),value){next->
    if(next!=value){if(live)player.applyLive(JSONObject().put(key,next)) else if(next=="current")s.changeResolution(0) else s.changeExactResolution(next)}
   }
  return PlayRow(spec,applies,restartKey=restartKey("picture:resolution",applies),liveKey=key.takeIf{live},game=split&&spec !is RowSpec.Link)
 }
 private fun tvFrameRate():PlayRow? {
  val key="display.fps";val support=standard(key)?:return null
  val applies=pageClass(key,support);val live=applies==Applies.NOW;val fixed=support.level=="fixed"
  val rates=if(support.values.isEmpty())listOf(30,60,90,120,144,165,240) else support.values.filterIsInstance<Number>().map{it.toInt()}.distinct()
  val listed=rates.filter{rate->
   rate in 30..240&&rate.toLong() in (support.min?:30)..(support.max?:240)&&
    if(live)facts()?.let{player.supportsLiveMode(it.width,it.height,rate)}==true else rate<=(c.support?.maxFps?:60)
  }.map{Choice(it,"$it")}
  val choices=if(live)listed else listOf(ClientSettings.DISPLAY_REFRESH_CHOICE)+listed
  val s=c.game
  val value=when{
   live->(this.live?.confirmed?.get(key) as? Number)?.toInt()?:facts()?.fps
   fixed->(support.values.firstOrNull() as? Number)?.toInt()
   else->s.fps.takeIf{fps->choices.any{it.value==fps}}?:choices.lastOrNull{it.value<=60}?.value
  }?:choices.lastOrNull()?.value
  val info=infoOf("picture:fps","Frame rate")
  val spec=if(fixed||live&&facts()==null||listed.isEmpty()||value==null)RowSpec.Link("picture:fps",info,value?.toString().orEmpty())
   else RowSpec.Pick("picture:fps",info,choices.including(Choice(value,"$value")),value){next->
    if(next!=value){if(live)player.applyLive(JSONObject().put(key,next)) else s.changeFps(next)}
   }
  return PlayRow(spec,applies,restartKey=restartKey("picture:fps",applies),liveKey=key.takeIf{live},game=split&&spec !is RowSpec.Link)
 }
 private fun tvHdr():PlayRow? {
  val support=standard("display.hdr")?:return null
  if(c.support?.hdr==false)return null
  if(support.level!="fixed")return row("picture:hdr")
  return PlayRow(RowSpec.Link("picture:hdr",infoOf("picture:hdr","HDR"),if(support.values.firstOrNull()==true)"On" else "Off"),Applies.RESTART)
 }
 /** Sheet 2.8's rows: changed live where the host's page says so (the TV), else shown as the host keeps them. */
 private fun upscaling():List<PlayRow> {
  val page=c.page?:return emptyList()
  val held:(String)->Any?=if(c.phone){{null}} else {{live?.confirmed?.get(it)}}
  // shortcut: the phone's height-only choice is taken as 16:9; exact modes are used as they are.
  val size=if(c.phone)c.game.exactResolution?:c.game.resolution.takeIf{it>0}?.let{"${it*16/9}x$it"} else playingSize()
  return upscalingRows(page.standard,held,size).map{r->
   val applies=if(c.phone)Applies.RESTART else pageClass(r.key,r.support)
   val editable=applies==Applies.NOW&&r.support.level!="fixed"&&r.choices.size>1
   val spec=if(editable)RowSpec.Pick(r.key,SettingInfo(r.label,""),r.choices,r.value){next->if(next!=r.value)player.applyLive(JSONObject().put(r.key,next))}
    else RowSpec.Link(r.key,SettingInfo(r.label,"Change on the host"),r.valueLabel)
   PlayRow(spec,applies,liveKey=r.key.takeIf{editable})
  }
 }
 fun picture():List<PlayRow> {
  val head=if(c.phone)listOfNotNull(followResolution()?:phoneResolution(),row("picture:fps"),row("picture:hdr").takeIf{c.support?.hdr!=false})
   else listOfNotNull(followResolution()?:tvResolution(),tvFrameRate(),tvHdr())
  // Frame rate: the cap, then the rate presented now ([StreamPlayer.perf], sampled each second while playing).
  val now=player.perf?.fps
  return head.map{if(it.key=="picture:fps")PlayRow(it.spec.showingNow(now),it.applies,it.advanced,it.restartKey,it.liveKey,it.game,it.note) else it}+upscaling()+rows("streaming:frame_pacing","streaming:match_refresh","app:picture_fit")
 }

 // ---- Stream ----
 /**
  * Video codec while the host changes it in place: Auto, always, named by the running stream's codec ("Auto (HEVC)"),
  * and the codecs this device decodes. A codec applies to this session only; Auto changes nothing on the host and
  * shows that the choice is the host's again.
  */
 private fun liveCodec():PlayRow? {
  if(!player.liveCodec||!liveAvailable)return null
  val current=facts()?.codec?:return null
  val value=if(onAuto())"auto" else current
  val choices=ClientSettings.codecs(c.support?.codecs,autoCodec()).including(Choice(current,codecName(current)))
  return PlayRow(RowSpec.Pick("streaming:codec",infoOf("streaming:codec","Video codec"),choices,value){next->
   if(next!=value)player.applyLive(JSONObject().put(LIVE_CODEC_KEY,next))
  },Applies.NOW,liveKey=LIVE_CODEC_KEY)
 }
 fun stream():List<PlayRow> =rows("streaming:auto_bitrate","streaming:bitrate","streaming:max_bitrate")+
  listOfNotNull(liveCodec()?:row("streaming:codec"))+rows("streaming:latency","streaming:chroma","streaming:fec")

 // ---- Sound ----
 fun sound():List<PlayRow> =rows("streaming:stream_audio","streaming:audio_channels")+
  listOfNotNull(row("streaming:microphone"){player.syncMicrophone();c.microphone(it as Boolean)})+
  rows("streaming:audio","streaming:system_audio_effects","streaming:audio_frame")

 // ---- Controls ----
 private fun action(key:String,title:String,run:(()->Unit)?)=run?.let{PlayRow(RowSpec.Link(key,SettingInfo(title,""),"",open=it),Applies.NOW)}
 private fun pad()=c.pad?.let{p->PlayRow(RowSpec.Pick(PAD_ROW,SettingInfo("Virtual controller",""),padChoices(p.automatic),p.value){next->if(next!=p.value)p.change(next)},Applies.NOW,game=true)}
 // With a pad family on its own layout, choosing the shown one gives it to every pad.
 private fun layout()=c.layout?.let{l->val now=l.layouts.active.orEmpty();val mixed=l.layouts.others.isNotEmpty()
  PlayRow(RowSpec.Pick(LAYOUT_ROW,SettingInfo("Layout",""),layoutChoices(l.layouts),now){next->if(next!=now||mixed)l.change(next.ifEmpty{null})}.also{it.reselect=mixed},Applies.NOW,game=true,note=l.layouts.note)}
 fun controls():List<PlayRow> {
  val input=player.input
  return listOfNotNull(
   pad(),
   layout(),
   row("app:deadzone"){input.deadZone=(it as Int)/100f},
   row("app:swap_face_buttons"){input.swapFaceButtons=it as Boolean},
   row("app:capture_mouse"),
   row("app:touch_mode"){input.directTouch=it=="direct"},
   row("app:touch_sensitivity"){input.touchSensitivity=(it as Int)/100f},
   action("controls:guide","Guide button",c.guide),
   action("controls:keyboard","Keyboard",c.keyboard.takeIf{player.canType}),
   action("controls:paste","Paste as typing",c.paste.takeIf{player.canType}),
  )
 }

 // ---- Info ----
 fun info():List<PlayRow> =rows("app:stats","app:stats_position","streaming:stats_overlay")
}
