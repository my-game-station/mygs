package app.mygs.ui

import android.content.Context
import android.content.res.Configuration
import androidx.compose.foundation.text.BasicText as PlainText
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ColorProducer
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.LayoutDirection
import app.mygs.core.settings.AppLanguage
import java.util.Locale

/** The app's language (Settings > App > Language): the catalogue in use and the direction its screens read in. */
object Strings {
 @Volatile private var catalogue:Catalogue?=null
 private var loaded:String?=null
 /** Changes with the language: text that read it is drawn again. */
 var revision by mutableIntStateOf(0);private set
 var rightToLeft by mutableStateOf(false);private set

 /** [choice] is the saved setting ("" follows the device). English loads nothing: the code's text is shown as it is. */
 fun load(context:Context,choice:String){
  val tag=AppLanguage.resolve(choice,context.resources.configuration.locales[0].toLanguageTag())
  if(tag==loaded)return
  use(if(tag=="en")null else read(context,tag),tag)
 }
 /** Every catalogue string in English and in [tag], paired by resource; a string not translated yet is left out. */
 private fun read(context:Context,tag:String):Catalogue? {
  fun resources(locale:Locale)=context.createConfigurationContext(Configuration(context.resources.configuration).apply{setLocale(locale)}).resources
  val english=resources(Locale.ENGLISH);val here=resources(Locale.forLanguageTag(tag))
  val pairs=HashMap<String,String>()
  val ids=english.obtainTypedArray(R.array.catalogue)
  try{for(i in 0 until ids.length()){val id=ids.getResourceId(i,0);if(id==0)continue;val key=english.getString(id);val text=here.getString(id);if(text!=key)pairs[key]=text}} finally{ids.recycle()}
  return if(pairs.isEmpty())null else Catalogue(pairs,AppLanguage.rightToLeft(tag))
 }
 fun use(c:Catalogue?,tag:String){catalogue=c;loaded=tag;AppLanguage.tag=tag;rightToLeft=AppLanguage.rightToLeft(tag);revision++}
 fun translate(text:String)=catalogue?.translate(text)?:text
}

/** [text] in the app's language, for text that does not pass through [BasicText]: a notification, a toast, a spoken label. */
fun tr(text:String):String{Strings.revision;return Strings.translate(text)}

/** The direction the app's language reads in, kept for [AppDirection] inside a [LeftToRight] part. */
val LocalAppDirection=staticCompositionLocalOf{LayoutDirection.Ltr}

/** The root of each app: loads the language chosen in Settings (or the device's) and lays the screens out in its direction. */
@Composable
fun LanguageRoot(choice:String,content:@Composable ()->Unit){
 val context=LocalContext.current;val configuration=LocalConfiguration.current
 remember(choice,configuration){Strings.load(context,choice)}
 val direction=if(Strings.rightToLeft)LayoutDirection.Rtl else LayoutDirection.Ltr
 CompositionLocalProvider(LocalLayoutDirection provides direction,LocalAppDirection provides direction,content=content)
}

/** What must not mirror: the picture and what lies on it, a controller's drawing, a keyboard, the pairing symbols' order, figures. */
@Composable
fun LeftToRight(content:@Composable ()->Unit)=CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr,content=content)

/** Back to the language's direction inside a [LeftToRight] part: a panel of text over the picture. */
@Composable
fun AppDirection(content:@Composable ()->Unit)=CompositionLocalProvider(LocalLayoutDirection provides LocalAppDirection.current,content=content)

/** The screens' text: Compose's BasicText with [text] in the app's language ([Catalogue]). */
@Composable
fun BasicText(text:String,modifier:Modifier=Modifier,style:TextStyle=TextStyle.Default,onTextLayout:((TextLayoutResult)->Unit)?=null,
 overflow:TextOverflow=TextOverflow.Clip,softWrap:Boolean=true,maxLines:Int=Int.MAX_VALUE,minLines:Int=1,color:ColorProducer?=null,autoSize:TextAutoSize?=null)=
 PlainText(tr(text),modifier,style,onTextLayout,overflow,softWrap,maxLines,minLines,color,autoSize)
