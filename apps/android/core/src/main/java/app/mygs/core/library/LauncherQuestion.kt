package app.mygs.core.library

import org.json.JSONObject

/** The launcher extension a host's `launcher-required` question offers to add. [ownCopy]: the game's own copy can still run. */
data class LauncherNeeded(val id:String,val name:String,val url:String,val ownCopy:Boolean){
 val question get()="Needs $name"
}

const val LAUNCHER_REQUIRED="launcher-required"
const val LAUNCHER_ADD="add"
const val LAUNCHER_OWN_COPY="own_copy"

private val EXTENSION_ID=Regex("[a-z0-9][a-z0-9-]{0,31}")

/** The question in a host's refusal [error], with the same checks as the desktop: an extension id and a GitHub URL, else null. */
fun launcherNeeded(error:JSONObject?):LauncherNeeded? {
 if(error?.optString("code")!=LAUNCHER_REQUIRED)return null
 val l=error.optJSONObject("launcher")?:return null
 val id=l.optString("id");val name=l.optString("name").trim();val url=l.optString("url")
 if(!EXTENSION_ID.matches(id)||name.isEmpty()||!url.startsWith("https://github.com/"))return null
 return LauncherNeeded(id,name,url,l.optBoolean("own_copy"))
}
