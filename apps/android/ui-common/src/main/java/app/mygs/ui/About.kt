package app.mygs.ui

import app.mygs.core.library.sourceName
import app.mygs.core.settings.codecNames
import app.mygs.core.settings.hdrText
import app.mygs.core.settings.screenText
import app.mygs.receiver.DecodeSupport

// Settings' drawn parts that the TV and the phone share: About's points and facts, store names and emulator logos.

val ABOUT_POINTS=listOf(
 Triple(R.drawable.ic_library,"One library","Stores, emulators and your own installs, side by side."),
 Triple(R.drawable.ic_tv,"Play anywhere","On the host itself, or streamed to a TV, laptop or phone."),
 Triple(R.drawable.ic_zap,"No hassle","Choose a game and play. MyGS prepares everything else."),
 Triple(R.drawable.ic_settings,"One set of settings","Picture, streaming and emulator options, all in the same place."),
)

/** One fact about this device, drawn as a card: [value] is the fact and [detail] the line under it. */
class AboutFact(val icon:Int,val label:String,val value:String,val detail:String)
/** This device's own facts: the device ([deviceIcon] draws it), its screen, what it decodes and the group's hosts. */
fun aboutFacts(name:String,model:String,android:String,sup:DecodeSupport?,hosts:Int,online:Int,deviceIcon:Int=R.drawable.ic_tv)=listOf(
 AboutFact(deviceIcon,"Device",name,listOf(model,if(android.isBlank())"" else "Android $android").filter{it.isNotBlank()}.joinToString(" · ")),
 AboutFact(R.drawable.ic_monitor,"Screen",sup?.let(::screenText)?:"Unknown",sup?.let(::hdrText)?:""),
 AboutFact(R.drawable.ic_cpu,"Decoder",sup?.let(::codecNames)?:"Unknown",sup?.let{"Up to ${it.maxFps} frames a second"}?:""),
 AboutFact(R.drawable.ic_laptop,"Hosts","$hosts in the group","$online online"),
)
/** A source as About names it: the desktop's names (storeIdentity.ts), one for each mark. */
fun aboutSourceName(source:String)=when(storeLogo(source)){
 R.drawable.store_steam->"Steam";R.drawable.store_epicgames->"Epic Games";R.drawable.store_kytyps5->"KytyPS5"
 else->if(source=="local")"Added by you" else sourceName(source)
}
/** Where the library's games come from, once each by name (the desktop's "Your games come from"). */
fun aboutSources(sources:List<String>)=sources.filter{it.isNotBlank()}.distinctBy(::aboutSourceName).sortedBy(::aboutSourceName).take(8)

/** An emulator's own logo, for the two that have one here; the others show the package icon. */
fun emulatorLogo(id:String):Int? =storeLogo(id)
