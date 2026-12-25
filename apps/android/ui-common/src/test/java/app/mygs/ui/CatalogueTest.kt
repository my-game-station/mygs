package app.mygs.ui

import app.mygs.core.settings.AppLanguage
import org.junit.Assert.*
import org.junit.Test
import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import app.mygs.core.stream.LaunchSteps

/** The catalogue files (res/values/strings.xml and its translations), the texts the screens hold, and how a text is found. */
class CatalogueTest {
 private val module=File(System.getProperty("user.dir"))
 private val res=File(module,"src/main/res")

 /** Android's own escapes in a string resource. */
 private fun plain(text:String)=Regex("""\\(.)""").replace(text){m->if(m.groupValues[1]=="n")"\n" else m.groupValues[1]}
 private fun strings(folder:String):Map<String,String>{
  val nodes=DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(File(res,"$folder/strings.xml")).getElementsByTagName("string")
  val out=LinkedHashMap<String,String>()
  for(i in 0 until nodes.length){val n=nodes.item(i);val name=n.attributes.getNamedItem("name").nodeValue;assertNull("$folder: $name twice",out.put(name,plain(n.textContent)))}
  return out
 }
 private val english=strings("values")
 private val languages=res.list()!!.filter{it.startsWith("values-")&&File(res,"$it/strings.xml").isFile}
 /** A key as the code's text reads once its changing parts are `%s`. */
 private fun shape(key:String)=key.replace(Regex("""%\d\$[sd]|%d"""),"%s")
 private fun parts(text:String)=Regex("""%%|%(\d\$)?[sd]""").findAll(text).filter{it.value!="%%"}.count()

 @Test fun every_key_is_in_every_language_and_in_the_index(){
  assertEquals(listOf("values-ar"),languages)
  for(folder in languages){
   val there=strings(folder)
   assertEquals("$folder lacks",emptySet<String>(),english.keys-there.keys)
   assertEquals("$folder has no English for",emptySet<String>(),there.keys-english.keys)
   // The same changing parts, so a translation never drops or invents one.
   for((name,text) in there)assertEquals("$folder $name",parts(english.getValue(name)),parts(text))
  }
  val index=Regex("""<item>@string/(\w+)</item>""").findAll(File(res,"values/catalogue.xml").readText()).map{it.groupValues[1]}.toList()
  assertEquals("catalogue.xml lists each string once",english.keys.toList().sorted(),index.sorted())
  assertEquals("two names for one text",english.size,english.values.toSet().size)
 }

 @Test fun arabic_is_translated_and_no_key_matches_everything(){
  val arabic=strings("values-ar")
  for((name,text) in arabic)assertTrue("$name is not Arabic: $text",text.any{it in '\u0600'..'\u06FF'}||text=="→")
  // A key made only of changing parts would swallow every text.
  for(key in english.values)assertTrue(key,Catalogue.pieces(key).filter{!it.place}.sumOf{p->p.text.count{it.isLetter()}}>=2||parts(key)==0)
 }

 /** Kotlin's string literals in [source]: each as its text with `%s` for a `$name` or `${...}` part and `%%` for a percent sign. */
 private fun literals(source:String):List<String>{
  val out=ArrayList<String>();var i=0;val n=source.length
  fun code(inner:Boolean){
   var depth=0
   while(i<n){
    val c=source[i]
    when {
     source.startsWith("//",i)->{while(i<n&&source[i]!='\n')i++}
     source.startsWith("/*",i)->{val end=source.indexOf("*/",i);i=if(end<0)n else end+2}
     c=='"'->{
      val raw=source.startsWith("\"\"\"",i);i+=if(raw)3 else 1
      val text=StringBuilder()
      while(i<n){
       val d=source[i]
       if(raw&&source.startsWith("\"\"\"",i)){i+=3;break}
       if(!raw&&d=='"'){i++;break}
       if(!raw&&d=='\\'){
        val e=source[i+1]
        if(e=='u'){text.append(source.substring(i+2,i+6).toInt(16).toChar());i+=6}
        else {text.append(when(e){'n'->'\n';'t'->'\t';else->e});i+=2}
       }
       else if(d=='$'&&i+1<n&&source[i+1]=='{'){i+=2;code(true);text.append("%s")}
       else if(d=='$'&&i+1<n&&(source[i+1].isLetter()||source[i+1]=='_')){i++;while(i<n&&(source[i].isLetterOrDigit()||source[i]=='_'))i++;text.append("%s")}
       else {text.append(if(d=='%')"%%" else d.toString());i++}
      }
      out+=text.toString()
     }
     c=='\''->{i+=if(source[i+1]=='\\')(if(source[i+2]=='u')8 else 4) else 3}
     c=='{'->{depth++;i++}
     c=='}'->{if(inner&&depth==0){i++;return};depth--;i++}
     else->i++
    }
   }
  }
  code(false)
  return out
 }
 /** Text a person reads: it starts like a sentence or a label and is not an identifier, a route or a file name. */
 private fun readable(text:String)=Regex("[a-z]{2}").containsMatchIn(text)&&
  (Regex("""(%s |%s's )?[A-Z0-9+].*""",RegexOption.DOT_MATCHES_ALL).matches(text)||Regex("""%s [a-z].*""",RegexOption.DOT_MATCHES_ALL).matches(text))&&
  !(Regex("""[A-Za-z0-9_.:/\-]+""").matches(text)&&Regex("[_./:]").containsMatchIn(text))

 @Test fun the_tokenizer_reads_kotlin_strings(){
  assertEquals(listOf("x","Remove %s?","%s is 100%% on %s","a\"b"),literals("""val a="Remove ${'$'}{host.name("x")}?";val b="${'$'}game is 100% on ${'$'}host" // "not this"
   val c="a\"b";val d='"'"""))
 }

 /**
  * Every text the TV, the phone and the shared screens hold is in the catalogue, or is listed here as staying in
  * English: a name, a key of a keyboard, a figure of the stats overlay, a developer's message.
  */
 @Test fun every_screen_text_has_a_catalogue_key(){
  val keys=english.values.map(::shape).toSet()
  val missing=sortedSetOf<String>()
  for(part in listOf("../ui-common","../tv","../phone"))File(module,"$part/src/main/java").walkTopDown().filter{it.extension=="kt"}.forEach{file->
   for(literal in literals(file.readText()))for(line in literal.split("\n"))for(piece in line.split(" · ")){
    val text=piece.trim()
    if(readable(text)&&text !in keys&&text !in ENGLISH_ONLY)missing+="${file.name}: $text"
   }
  }
  assertEquals("Add these to res/values/strings.xml (and each translation), or to ENGLISH_ONLY",emptyList<String>(),missing.toList())
  // A text listed as English only and also translated is listed by mistake.
  assertEquals(emptySet<String>(),ENGLISH_ONLY intersect keys)
 }

 private fun catalogue()=Catalogue(strings("values-ar").entries.associate{(name,text)->english.getValue(name) to text})

 @Test fun a_text_is_found_whole_by_shape_and_in_parts(){
  val c=Catalogue(mapOf("Remove" to "إزالة","Remove %s" to "إزالة %s","Remove %s?" to "إزالة %s؟","%d games" to "الألعاب: %d","%s wants to join %s" to "%2\$s <- %1\$s",
   "Stops short of 100%%" to "لا يصل إلى 100%%","Downloading %d%%" to "تنزيل %d%%","This %s" to "هذا %s","TV" to "التلفزيون","My devices" to "أجهزتي"))
  assertEquals("إزالة",c.translate("Remove"))
  // The most specific shape wins, and a name passes through as it is.
  assertEquals("إزالة Living room؟",c.translate("Remove Living room?"))
  assertEquals("إزالة Living room",c.translate("Remove Living room"))
  assertEquals("الألعاب: 12",c.translate("12 games"))
  assertEquals("a dozen games",c.translate("a dozen games"))
  assertEquals("Den <- Phone",c.translate("Phone wants to join Den"))
  assertEquals("لا يصل إلى 100%",c.translate("Stops short of 100%"))
  assertEquals("تنزيل 40%",c.translate("Downloading 40%"))
  // A changing part that is itself a catalogue text is translated too.
  assertEquals("هذا التلفزيون",c.translate("This TV"))
  // Lines, the parts of a dotted line and padded text are translated each on its own.
  assertEquals("أجهزتي · Home\nإزالة",c.translate("My devices · Home\nRemove"))
  assertEquals(" إزالة ",c.translate(" Remove "))
  // Unknown text is shown as it is.
  assertEquals("Hollow Knight",c.translate("Hollow Knight"))
  assertEquals("",c.translate(""))
 }

 @Test fun the_arabic_catalogue_reads_the_shared_settings_rows(){
  val c=catalogue()
  assertEquals("اللغة",c.translate("Language"))
  assertEquals("هذا التلفزيون",c.translate("This TV"))
  assertEquals("أكبر صورة يطلبها هذا الهاتف من المضيف. قد ترسل اللعبة والمضيف أقل منها.",c.translate("The largest picture this phone asks a host for. The game and the host may send less."))
  assertEquals("الشبكة · Home",c.translate("Network · Home"))
  assertEquals("الشبكة · المتصلة: 2",c.translate("Network · 2 on"))
  assertEquals("مغادرة شبكة Home",c.translate("Leave the Home network"))
  assertEquals("→",c.translate("←"))
  assertEquals("English",c.translate("English"))
 }

 @Test fun the_arabic_catalogue_translates_stream_timing_rows(){
  val c=catalogue()
  assertEquals("الالتقاط",c.translate("Capture"))
  assertEquals("الترميز",c.translate("Encode"))
 }

 @Test fun every_launch_step_line_is_translated_and_a_name_ending_in_again_is_not(){
  val c=catalogue();var s=LaunchSteps()
  for(stage in listOf("checking","starting_steam","signing_in","installing_requirements","syncing_saves","starting_game"))for(note in listOf(null,"slow","repeat")){
   s=s.next("preparing",stage,null,note)
   val shown=c.translate(s.text);assertTrue("${s.text}: $shown",shown.any{it in '\u0600'..'\u06FF'}&&"again" !in shown&&"Slow" !in shown)
  }
  // "again" is no shape of its own: a game's name or a host's sentence that ends in it stays whole.
  for(text in listOf("Here we go again","Restore the previous settings or close the game and launch again"))assertEquals(text,c.translate(text))
 }

 @Test fun arabic_reads_right_to_left_and_english_left_to_right(){
  assertEquals("ar",AppLanguage.resolve("","ar-EG"));assertEquals("en",AppLanguage.resolve("","fr-FR"));assertEquals("en",AppLanguage.resolve("en","ar-EG"));assertEquals("ar",AppLanguage.resolve("ar","en-US"))
  Strings.use(catalogue(),"ar")
  try{
   assertTrue(Strings.rightToLeft);assertEquals("ar",AppLanguage.tag);assertEquals("الإعدادات",tr("Settings"))
  } finally{Strings.use(null,"en")}
  assertFalse(Strings.rightToLeft);assertEquals("en",AppLanguage.tag);assertEquals("Settings",tr("Settings"))
  // Both apps lay out right to left, and the icons that point along the reading direction flip with it.
  for(app in listOf("tv","phone"))assertTrue(app,"android:supportsRtl=\"true\"" in File(module,"../$app/src/main/AndroidManifest.xml").readText())
  for(icon in listOf("ic_chevron_right","ic_log_out"))assertTrue(icon,"android:autoMirrored=\"true\"" in File(res,"drawable/$icon.xml").readText())
 }

 companion object {
  /** Screen text that stays in English in every language. */
  val ENGLISH_ONLY=setOf(
   // Names: stores, controllers, libraries.
   "Steam","Epic Games","KytyPS5","DualSense","DualSense Edge","DualShock 4","Xbox","Xbox 360","Switch","Switch Pro","CameraX","ZXing","MyGS device report","MyGS Test Scene","Ethernet","Android","Steam Runtime %s",
   // TV input types, and Home: also a network's name, so it stays whole in a dotted line or a sentence.
   "Component","S-Video","DisplayPort","Home",
   // Keys of a keyboard and marks drawn on a controller.
   "Esc","Tab","Enter","Backspace","Shift","Ctrl","Alt","Control=Input","Accel","Create","Pitch","Roll","Yaw","Blue","Red","Green","Pink","Options","Share",
   // Figures: units and the stats overlay.
   "%s Mbps","%s ms jitter","%s dp","%s Mbps received","Loss %s","%s total","FEC repairs %s","Dropped %s","Decode %s","1%% low %s","Receiver CPU %s",
   "Loss repeats every %s s","Capture %s","Encode %s","%s of %s","Finger %s","Left %s, %s","Right %s, %s","Touchpad %s","Mouse %s, %s","Scroll %s, %s",
   // Shapes too loose to match safely: a name on a name.
   "%s on %s","New %s",
   // Messages for a developer and log tags.
   "MygsShelf","Game menu %s moved %s from %s to %s",
   "MygsPlayback","MygsMatrix","MygsArt","Controls not provided","TvUi not provided","Invalid number","Invalid codec","Matrix receiver error","MyGS matrix_resolution %s %s","ComponentActivity still delivers it",
  )
 }

 @Test fun numbers_keep_their_order_in_a_line_that_reads_from_the_right(){
  fun lri(t:String)="\u2066$t\u2069"
  val c=Catalogue(mapOf("Paused" to "متوقف","%s played" to "%s لعب"),rightToLeft=true)
  for(t in listOf("1280 × 720","0 / 17","4.7 GB","40 %","5%","64 dp","2:00 AM"))assertEquals(lri(t),c.translate(t))
  assertEquals("متوقف · "+lri("70%"),c.translate("Paused · 70%"))
  assertEquals(lri("12 GB")+" لعب",c.translate("12 GB played"))
  // A name with a number, and English that ends in a letter, read right already; a sentence keeps its last mark at its end.
  for(t in listOf("Portal 2","17","4.2 GB from the publisher"))assertEquals(t,c.translate(t))
  assertEquals(lri("What should it be called?"),c.translate("What should it be called?"))
  assertEquals("1280 × 720",Catalogue(mapOf("a" to "b")).translate("1280 × 720"))
 }
}
