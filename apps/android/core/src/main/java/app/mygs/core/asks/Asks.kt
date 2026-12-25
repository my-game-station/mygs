package app.mygs.core.asks

import app.mygs.core.group.GroupWords
import app.mygs.core.panel.PageItem
import app.mygs.core.panel.PanelReply
import app.mygs.core.panel.encodePageValue
import app.mygs.core.panel.isPairedPageValue
import app.mygs.core.panel.pageObjects
import app.mygs.core.panel.pageString
import app.mygs.core.panel.parsePage
import app.mygs.core.settings.AppLanguage
import org.json.JSONObject
import app.mygs.core.panel.decodePageValue

// A host's questions (bridge/API.md): records the host serves in this device's language. The app draws
// the description and sends the picked choice's id; the host decides who may answer, how a question shows and what an
// answer does.

const val ASKS="/mygs/v1/asks"

/** What picking a choice means; a role this app does not know reads as [DANGER], so it is never answered in passing. */
enum class AskRole{NORMAL,SAFE,DANGER}
data class AskChoice(val id:String,val label:String,val role:AskRole,val default:Boolean,val locked:Boolean)
data class Question(val id:String,val title:String,val body:String?,val items:List<PageItem>,val choices:List<AskChoice>){
 /** The choice focus starts on: the served default, never a dangerous or locked one. */
 val first get()=choices.indexOfFirst{it.default&&!it.locked&&it.role!=AskRole.DANGER}
  .takeIf{it>=0}?:choices.indexOfFirst{!it.locked&&it.role!=AskRole.DANGER}
}

/** How the host wants a question to show by itself; a word this app does not know is [TOAST_OPEN]. */
enum class AskForm{WINDOW,TOAST,TOAST_OPEN}

/**
 * One open question. [mine]: this device caused it. [hold]: a game runs on its host, so nothing shows by itself.
 * [form] null: it is only listed. Without a [question] it is answered on the host: [onHost] when the host says so,
 * else this app does not know the description.
 */
data class Ask(val id:String,val revision:Int,val game:String?,val gameTitle:String?,val created:Long,
 val hold:Boolean,val mine:Boolean,val form:AskForm?,val question:Question?,val onHost:Boolean=false){
 /** Its answers fit on a card: the host said so, and nothing on it needs a window. */
 val inPlace get()=form==AskForm.TOAST&&question!=null&&question.items.isEmpty()&&question.choices.size<=2&&
  question.choices.none{it.locked||it.role==AskRole.DANGER}
}

fun parseAsk(json:JSONObject?):Ask? =runCatching{
 val o=json?:return null
 Ask(o.getString("id"),o.getInt("revision"),o.pageString("game"),o.pageString("game_title"),o.optLong("created"),
  o.optBoolean("hold"),o.optBoolean("mine"),
  when(o.pageString("present")){null->null;"window"->AskForm.WINDOW;"toast"->AskForm.TOAST;else->AskForm.TOAST_OPEN},
  parseQuestion(o.optJSONObject("question")),o.pageString("locked")!=null)
}.getOrNull()
fun parseAsk(json:String?):Ask? =parseAsk(runCatching{JSONObject(json?:return null)}.getOrNull())

/** Null for a description this app cannot draw whole: no title, no choices, or something to fill in it does not know. */
private fun parseQuestion(q:JSONObject?):Question?{
 val title=q?.pageString("title")?:return null
 val items=q.optJSONArray("items")?.let{raw->
  val page=JSONObject().put("sections",org.json.JSONArray().put(JSONObject().put("id","ask").put("surface","panel").put("items",raw)))
  parsePage(page.toString()).sections.single().items.also{if(it.size!=raw.length())return null}
   .map{it.copy(value=it.value?:decodePageValue(it.raw.opt("default")))}
 }.orEmpty()
 if(items.any{!it.isPairedPageValue()||it.locked!=null})return null
 val raw=q.pageObjects("choices")
 val choices=raw.map{c->AskChoice(c.pageString("id")?:return null,c.pageString("label")?:return null,
  when(c.pageString("role")){null,"normal"->AskRole.NORMAL;"safe"->AskRole.SAFE;else->AskRole.DANGER},c.optBoolean("default"),c.optBoolean("locked"))}
 if(choices.isEmpty())return null
 return Question(q.optString("id"),title,q.pageString("body")?.takeIf{it.isNotBlank()},items,choices)
}

/** Reads and answers name the language on GET too: the host answers with its text already translated. */
fun askBody()=JSONObject().put("locale",AppLanguage.tag)
fun answerBody(ask:Ask,choice:String,values:Map<String,Any?> = emptyMap()):JSONObject=askBody().put("revision",ask.revision).put("choice",choice).apply{
 // What was left as served is sent too: the answer covers what was shown.
 val all=ask.question?.items.orEmpty().associate{it.id to (values[it.id]?:it.value)}.filterValues{it!=null}
 if(all.isNotEmpty())put("values",JSONObject().apply{all.forEach{(k,v)->put(k,encodePageValue(v))}})
}

/** The open questions of a list reply; null when the host did not say (no answer, a failure): what is shown stays. A host from before questions has none. */
fun parseAsks(reply:PanelReply?):List<Ask>?{
 if(reply==null)return null
 if(reply.status!=200)return if(oldHost(reply))emptyList() else null
 val items=runCatching{JSONObject(reply.text).getJSONArray("asks")}.getOrNull()?:return null
 return (0 until items.length()).mapNotNull{parseAsk(items.optJSONObject(it))}
}
private fun code(reply:PanelReply)=runCatching{JSONObject(reply.text).optJSONObject("error")?.pageString("code")}.getOrNull()
/** 404, or 400 without a typed code: a host that has no questions yet. */
private fun oldHost(reply:PanelReply)=reply.status==404||reply.status==400&&code(reply)==null

sealed interface Answered{
 /** Taken: a line for this device, the question that follows, and whether to press Play again. */
 data class Done(val word:String?,val message:String?,val next:Ask?,val play:Boolean):Answered
 /** Answered elsewhere or gone: it closes without a word. */
 data object Over:Answered
 /** Another revision is served now: read it and show it again. */
 data object Changed:Answered
 /** The question stays open; [text] says why. */
 data class Refused(val code:String?,val text:String):Answered
}

fun parseAnswer(reply:PanelReply?,host:String):Answered{
 if(reply==null)return Answered.Refused(null,"The host did not answer")
 if(reply.status==200){
  val o=runCatching{JSONObject(reply.text)}.getOrNull()?:JSONObject()
  return Answered.Done(o.pageString("done"),o.pageString("message")?.takeIf{it.isNotBlank()},parseAsk(o.optJSONObject("next")),o.pageString("then")=="play")
 }
 if(oldHost(reply))return Answered.Over
 return when(val code=code(reply)){
  "ask-answered","ask-unknown"->Answered.Over
  "ask-changed"->Answered.Changed
  else->Answered.Refused(code,when(code){
   "remote-install-off","remote-uninstall-off"->GroupWords.refusal(code,host,null)
   "own-request","choice-not-offered","value-invalid","invalid-request"->"This answer is not available"
   "action-failed"->"The action did not finish"
   else->"Not saved"
  })
 }
}
