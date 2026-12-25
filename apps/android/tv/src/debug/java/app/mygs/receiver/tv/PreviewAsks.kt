package app.mygs.receiver.tv

import androidx.compose.runtime.snapshotFlow
import app.mygs.core.asks.ASKS
import app.mygs.core.library.HostStatus
import app.mygs.core.panel.PanelReply
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject

/**
 * Sample questions for [TvPreview], served and answered as a host does, so the real toast, list, window and answers run.
 * Each host first answers with none: what comes after is new, and shows as it would. Scenes: `window`, `danger`, `window3`,
 * `toast`, `toast20`, `open`, `long`, `text`, `several`, `game` (Neon Drift) and `play` (Play of Castle Quest asks).
 */
internal class PreviewAsks(private val den:String,private val deck:String,private val game:(Int)->String){
 /** A served question: [id], its host, how it shows, what it is about, its words in English and Arabic, then the choices. */
 private class Choice(val id:String,val en:String,val ar:String,val role:String?=null,val default:Boolean=false,val locked:Boolean=false)
 private class Sample(val id:String,val host:String,val present:String,val title:Pair<String,String>,val choices:List<Choice>,
  val gameTitle:String?=null,val game:String?=null,val mine:Boolean=false,val body:Pair<String,String>?=null,val minutes:Int=0,val items:String?=null)

 private val saves=Sample("saves",den,"window","Remove saves too?" to "هل تريد إزالة ملفات الحفظ أيضاً؟",
  listOf(Choice("keep","No","لا","safe",default=true),Choice("delete","Yes","نعم","danger")),"Neon Drift",mine=true,minutes=42)
 private val dangerFirst=Sample("danger",den,"window",saves.title,saves.choices.reversed(),"Neon Drift",mine=true)
 private val proton=Sample("proton",deck,"window","Proton 9 is not installed" to "لم يتم تثبيت Proton 9",
  listOf(Choice("default","Use default (Proton-CachyOS 11.0-20261015)","استخدام الافتراضي (Proton-CachyOS 11.0-20261015)","safe",default=true),
   Choice("download","Download Proton 9","تنزيل Proton 9",locked=true),Choice("cancel","Cancel","إلغاء")),"Star Forge",mine=true)
 private val usb=Sample("usb",den,"toast","Tablet wants to use G29 Driving Force Racing Wheel" to "يريد الجهاز اللوحي استخدام G29 Driving Force Racing Wheel",
  listOf(Choice("deny","Deny","رفض","safe",default=true),Choice("allow","Allow","سماح")))
 private val twenty=Sample("twenty",den,"toast","Star Forge needs a restart to finish" to "تحتاج Star Forge إلى إعادة تشغيل لإكمال التثبيت",
  listOf(Choice("no","Not on this machine!","ليس على هذا الجهاز!!","safe",default=true),Choice("yes","Download and restart","تنزيل وإعادة التشغيل")))
 private val long=Sample("long",den,"toast_open","Download the high resolution texture and voice files for this game before it starts for the first time on this device?" to
  "هل تريد تنزيل ملفات الصور عالية الدقة وملفات الصوت لهذه اللعبة قبل أن تبدأ للمرة الأولى على هذا الجهاز؟",
  listOf(Choice("all","Download everything now and start the game when it has finished.","تنزيل كل شيء الآن وبدء اللعبة عند الانتهاء."),
   Choice("without","Start the game without them and ask me again next time I play it","بدء اللعبة بدونها وسؤالي مرة أخرى في المرة القادمة","safe",default=true),Choice("cancel","Cancel","إلغاء")),
  "A Game With A Rather Long Name Here",body="4.2 GB from the publisher." to "4.2 غ.ب من الناشر.")
 private val dlss=Sample("dlss",deck,"toast","Download extra NVIDIA DLSS files?" to "هل تريد تنزيل ملفات NVIDIA DLSS الإضافية؟",
  listOf(Choice("no","No","لا","safe",default=true),Choice("yes","Yes","نعم")),"Neon Drift",game(3),
  body="59 MB from NVIDIA. NVIDIA's licence applies." to "59 م.ب من NVIDIA. تسري رخصة NVIDIA.")
 private val text=Sample("text",den,"window","What is this controller called?" to "ما اسم ذراع التحكم هذه؟",
  listOf(Choice("save","Save","حفظ",default=true),Choice("cancel","Cancel","إلغاء","safe")),mine=true,
  items="""[{"id":"name","label":"Name","default":"Home","kind":"text","max_len":32}]""")

 /** Asked by Play of Castle Quest in the scene "play". */
 private val before=Sample("before",den,"window",dlss.title,dlss.choices,"Castle Quest",game(4),mine=true,body=dlss.body)

 private val open=ArrayList<Sample>()
 private val asked=HashSet<String>()
 private val created=System.currentTimeMillis()

 fun start(app:TvApp,scene:String,scope:CoroutineScope){
  open+=when(scene){
   "window"->listOf(saves);"danger"->listOf(dangerFirst);"window3"->listOf(proton);"toast"->listOf(usb);"toast20"->listOf(twenty);"open"->listOf(Sample("proton",deck,"toast_open",proton.title,proton.choices,"Star Forge"))
   "long"->listOf(long);"text"->listOf(text);"several"->listOf(usb,twenty,long);"game"->listOf(dlss);else->emptyList()
  }
  app.asks=app.askCenter(::call)
  // Only an online host is asked. Read twice: once with none, then what is new.
  scope.launch{
   snapshotFlow{app.model.views}.first{v->v.count{it.status==HostStatus.ONLINE}==2}
   app.asks.refresh();app.asks.refresh()
  }
 }

 @Synchronized private fun call(host:String,method:String,path:String,body:JSONObject?,etag:String?):PanelReply?{
  if(method=="GET"&&path==ASKS)return PanelReply(200,JSONObject().put("asks",JSONArray(if(asked.add(host))emptyList() else open.filter{it.host==host}.map{json(it,body?.optString("locale")=="ar")})).toString())
  if(method!="POST")return null
  if(path=="$ASKS/launch"){Thread.sleep(600);open+=before;return PanelReply(200,JSONObject().put("ask",json(before,body?.optString("locale")=="ar")).toString())}
  val sample=open.firstOrNull{path=="$ASKS/${it.id}/answer"}?:return PanelReply(410,"""{"error":{"code":"ask-unknown"}}""")
  // Long enough to see the answer on its way.
  Thread.sleep(600)
  open-=sample
  return PanelReply(200,JSONObject().put("done","ok").apply{if(sample===saves&&body?.optString("choice")=="keep")put("message","Saves kept on Cedar")}.toString())
 }
 private fun json(s:Sample,ar:Boolean):JSONObject{
  fun Pair<String,String>.word()=if(ar)second else first
  return JSONObject().put("id",s.id).put("revision",1).put("created",created-s.minutes*60_000L).put("hold",false).put("mine",s.mine).put("present",s.present)
   .put("game",s.game).put("game_title",s.gameTitle).put("question",JSONObject().put("id",s.id).put("title",s.title.word()).put("body",s.body?.word())
    .put("items",s.items?.let(::JSONArray)).put("choices",JSONArray(s.choices.map{c->
     JSONObject().put("id",c.id).put("label",(c.en to c.ar).word()).put("role",c.role).put("default",c.default).put("locked",c.locked)})))
 }
}
