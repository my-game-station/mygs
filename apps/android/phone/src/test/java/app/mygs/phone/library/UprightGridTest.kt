package app.mygs.phone.library

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Test

class UprightGridTest {
 /** Three on every phone, so a small one shows covers too, and more only where three would be larger than needed. */
 @Test fun three_covers_on_a_phone_and_more_on_a_tablet(){assertEquals(listOf(3,3,3,5),listOf(296,366,408,776).map{uprightColumns(it.dp)})}
}
