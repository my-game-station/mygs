package app.mygs.ui

/**
 * English text to another language. The code holds its English text; this finds the same text in the catalogue
 * (res/values/strings.xml, its translations beside it) when a screen draws it, so text built anywhere (the shared
 * settings rows, a host's answer turned into a sentence, a list made once at start) changes language without each
 * place asking. A key is the English text: `%s` stands for a changing part, `%d` for a number, `%%` for a percent
 * sign. A translation may reorder the parts with `%1$s`, `%2$s`. Text that matches nothing is shown as it is: a
 * game's or a device's name, or English not translated yet.
 */
class Catalogue(entries:Map<String,String>,private val rightToLeft:Boolean=false){
 private class Shape(val regex:Regex,val head:String,val tail:String,val out:String,val weight:Int)
 private val exact=HashMap<String,String>()
 private val shapes:List<Shape>
 // Text that matched a shape or nothing: a clock or a counter would otherwise be matched again on every frame.
 private val seen=object:LinkedHashMap<String,String>(256,0.75f,true){
  override fun removeEldestEntry(eldest:MutableMap.MutableEntry<String,String>?)=size>1024
 }
 init{
  val found=ArrayList<Shape>()
  for((key,value) in entries){
   val parts=pieces(key)
   if(parts.none{it.place}){exact[parts.joinToString(""){it.text}]=fill(value,emptyList());continue}
   val regex=parts.joinToString(""){if(!it.place)Regex.escape(it.text) else if(it.text=="%d")NUMBER else "(.+?)"}
   found+=Shape(Regex(regex,RegexOption.DOT_MATCHES_ALL),if(parts.first().place)"" else parts.first().text,if(parts.last().place)"" else parts.last().text,value,parts.sumOf{if(it.place)0 else it.text.length})
  }
  // The most specific shape first: "Remove %s?" before "Remove %s".
  shapes=found.sortedByDescending{it.weight}
 }

 fun translate(text:String):String {
  exact[text]?.let{return it}
  if(text.length<2)return text
  synchronized(seen){seen[text]}?.let{return it}
  return compose(text).also{synchronized(seen){seen[text]=it}}
 }

 private fun compose(text:String):String {
  val core=text.trim()
  if(core.length!=text.length)return if(core.isEmpty())text else text.replace(core,translate(core))
  // Lines and the parts of a "one · two" line are translated each on its own.
  for(joint in JOINTS)if(joint in text)return text.split(joint).joinToString(joint,transform=::translate)
  for(s in shapes){
   if(!text.startsWith(s.head)||!text.endsWith(s.tail))continue
   val found=s.regex.matchEntire(text)?:continue
   return ordered(fill(s.out,found.groupValues.drop(1).map{exact[it]?:it}))
  }
  return ordered(text)
 }

 /**
  * Numbers keep their order in a line that reads from the right: "1280 × 720", "0 / 17", "4.7 GB". Text left in English
  * keeps its last mark at its end. English around a number needs nothing: it already reads from the left.
  */
 private fun ordered(text:String):String {
  if(!rightToLeft)return text
  if(LATIN.containsMatchIn(FIGURE.replace(text,"")))
   return if(ARABIC.containsMatchIn(text)||text.last() !in ".?!)")text else "\u2066$text\u2069"
  return FIGURE.replace(text){"\u2066${it.value}\u2069"}
 }

 companion object {
  private val JOINTS=listOf("\n"," · ")
  private val LATIN=Regex("[A-Za-z]")
  private val ARABIC=Regex("[\u0600-\u06FF]")
  /** Numbers joined by × or /, or one with its unit. */
  private val FIGURE=Regex("\\d+(?:[.,:]\\d+)*(?:(?:\\s?[×/]\\s?\\d+(?:[.,:]\\d+)*)+|\\s?(?:%|(?:[KMGT]?B|Mbps|kbps|Hz|fps|ms|dp|AM|PM)\\b))")
  private const val NUMBER="(-?\\d+(?:[.,]\\d+)?)"
  private val PLACE=Regex("%%|%s|%d|%(\\d)\\$[sd]")
  internal class Piece(val text:String,val place:Boolean)
  /** A key's fixed text and changing parts, in order; `%%` is a percent sign of the fixed text. */
  internal fun pieces(template:String):List<Piece>{
   val out=ArrayList<Piece>();val fixed=StringBuilder();var at=0
   fun flush(){if(fixed.isNotEmpty()){out+=Piece(fixed.toString(),false);fixed.clear()}}
   for(m in PLACE.findAll(template)){
    fixed.append(template,at,m.range.first);at=m.range.last+1
    if(m.value=="%%")fixed.append('%') else {flush();out+=Piece(m.value,true)}
   }
   fixed.append(template,at,template.length);flush()
   return out
  }
  /** [template] with its parts filled: `%s` and `%d` take [parts] in order, `%2$s` takes the second. */
  internal fun fill(template:String,parts:List<String>):String {
   var next=0
   return PLACE.replace(template){m->
    if(m.value=="%%")"%" else Regex.escapeReplacement(parts.getOrNull(m.groupValues[1].toIntOrNull()?.minus(1)?:next++)?:"")
   }
  }
 }
}
