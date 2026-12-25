package app.mygs.receiver.pairing

import org.junit.Assert.*
import org.junit.Test
import java.io.File

/** This device's key and group record must not leave the device by cloud backup or device transfer. */
class BackupRulesTest {
 private val main=File(System.getProperty("user.dir"),"src/main")

 @Test fun theManifestTurnsBackupOffAndReferencesTheExtractionRules() {
  val manifest=File(main,"AndroidManifest.xml").readText()
  assertTrue(manifest.contains("android:allowBackup=\"false\""))
  assertTrue(manifest.contains("android:dataExtractionRules=\"@xml/data_extraction_rules\""))
 }

 @Test fun everyDomainIsExcludedFromCloudBackupAndDeviceTransfer() {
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
