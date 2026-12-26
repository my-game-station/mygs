package app.mygs.core.asks

import org.junit.Assert.*
import org.junit.Test

class OwnNoticeTest {
 private fun own(version:String)=HostNotice("","MyGS","update:$version","MyGS $version is available","",5,false,"info",NoticeOpens.UPDATE)

 @Test fun theAppsOwnNoticeIsListedAndItsDismissalAsksNoHost(){
  val asked=mutableListOf<String>()
  val notices=HostNotices({_,m,p,_,_->asked+="$m $p";null},{emptyList()},{it()},{it()})
  notices.say(own("0.60.0"));notices.say(own("0.61.0"))
  assertEquals("one at a time",listOf("update:0.61.0"),notices.items.map{it.id})
  notices.refresh();assertEquals("no host takes it away",1,notices.items.size)
  notices.dismiss(notices.items.single());assertTrue(notices.items.isEmpty())
  notices.say(own("0.60.0"));notices.clear();assertTrue(notices.items.isEmpty())
  notices.say(own("0.60.0"));notices.say(null);assertTrue(notices.items.isEmpty())
  assertEquals(emptyList<String>(),asked)
 }
}
