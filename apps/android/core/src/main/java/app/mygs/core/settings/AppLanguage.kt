package app.mygs.core.settings

import org.json.JSONObject

/** The app's language: the choice in Settings, or the device's. English is the code's own text; anything not listed reads English. */
object AppLanguage {
 const val SYSTEM=""
 /** Each language is named in itself, so its reader finds it in any language. */
 val CHOICES=listOf(Choice(SYSTEM,"System default"),Choice("en","English"),Choice("ar","العربية"))
 /** The language in use, "en" or "ar"; the screens' catalogue (app.mygs.ui.Strings) sets it. */
 @Volatile var tag="en"
 /** [choice] is the saved setting, [system] the device's language tag ("ar-EG"). */
 fun resolve(choice:String,system:String)=choice.ifEmpty{system}.lowercase().substringBefore('-').substringBefore('_').takeIf{t->CHOICES.any{it.value==t}}?:"en"
 fun rightToLeft(tag:String)=tag=="ar"
 /**
  * What a read of a host-drawn page carries so the host answers in this language: `{"locale":"ar"}`. English sends
  * nothing, as before; a host that does not know the field ignores the body of a GET.
  */
 fun pageBody(method:String,path:String,tag:String=this.tag):JSONObject?=
  if(method=="GET"&&path.endsWith("/page")&&tag!="en")JSONObject().put("locale",tag) else null
}
