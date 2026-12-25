package app.mygs.phone

import org.junit.Assert.*
import org.junit.Test
import java.io.File

/** This phone's key and group record must not leave it by cloud backup or device transfer. */
class BackupRulesTest {
 private val main=File(System.getProperty("user.dir"),"src/main")

 @Test fun backup_is_off() {
  val manifest=File(main,"AndroidManifest.xml").readText()
  assertTrue(manifest.contains("android:allowBackup=\"false\""))
  assertTrue(manifest.contains("android:dataExtractionRules=\"@xml/data_extraction_rules\""))
 }

 @Test fun every_domain_is_excluded_from_cloud_backup_and_device_transfer() {
  val rules=File(main,"res/xml/data_extraction_rules.xml").readText()
  for(section in listOf("cloud-backup","device-transfer")){
   val body=Regex("<$section>(.*?)</$section>",RegexOption.DOT_MATCHES_ALL).find(rules)?.groupValues?.get(1)
   assertNotNull("missing <$section>",body)
   assertFalse("$section must not include anything",body!!.contains("<include"))
   for(domain in listOf("root","file","database","sharedpref","external"))
    assertTrue("$section keeps $domain",body.contains("<exclude domain=\"$domain\" path=\".\"/>"))
  }
 }
}
