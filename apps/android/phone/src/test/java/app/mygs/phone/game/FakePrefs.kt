package app.mygs.phone.game

/** In-memory SharedPreferences for JVM tests (a copy of core's, which phone tests cannot see). */
class FakePrefs:android.content.SharedPreferences {
 val map=mutableMapOf<String,Any?>()
 override fun getAll()=map
 override fun getString(k:String,d:String?)=map[k] as String? ?:d
 override fun getStringSet(k:String,d:MutableSet<String>?)=d
 override fun getInt(k:String,d:Int)=map[k] as Int? ?:d
 override fun getLong(k:String,d:Long)=map[k] as Long? ?:d
 override fun getFloat(k:String,d:Float)=map[k] as Float? ?:d
 override fun getBoolean(k:String,d:Boolean)=map[k] as Boolean? ?:d
 override fun contains(k:String)=k in map
 override fun registerOnSharedPreferenceChangeListener(l:android.content.SharedPreferences.OnSharedPreferenceChangeListener?){}
 override fun unregisterOnSharedPreferenceChangeListener(l:android.content.SharedPreferences.OnSharedPreferenceChangeListener?){}
 override fun edit()=object:android.content.SharedPreferences.Editor{
  override fun putString(k:String,v:String?)=apply{map[k]=v}
  override fun putStringSet(k:String,v:MutableSet<String>?)=this
  override fun putInt(k:String,v:Int)=apply{map[k]=v}
  override fun putLong(k:String,v:Long)=apply{map[k]=v}
  override fun putFloat(k:String,v:Float)=apply{map[k]=v}
  override fun putBoolean(k:String,v:Boolean)=apply{map[k]=v}
  override fun remove(k:String)=apply{map.remove(k)}
  override fun clear()=apply{map.clear()}
  override fun commit()=true
  override fun apply(){}
 }
}
