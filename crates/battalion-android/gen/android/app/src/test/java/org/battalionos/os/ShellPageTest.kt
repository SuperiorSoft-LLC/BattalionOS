package org.battalionos.os

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

// PHONE-PICKER-BUG-1: the script that hands a slot event to the (possibly frozen) shell page.
class ShellPageTest {
  @Test
  fun deliversTheEventAsTheChannelsMessageData() {
    val s = ShellPage.deliverScript("bosSlots", """{"ev":"request","id":"cal"}""")
    assertEquals(
      """(function(c){if(c&&typeof c.onmessage==='function')c.onmessage({data:"{\"ev\":\"request\",\"id\":\"cal\"}"});})(window.bosSlots);""",
      s,
    )
  }

  @Test
  fun aPageCannotEndTheLiteralOrTheScript() {
    val q = ShellPage.jsString("a\"b\\c\nd\re\tf</script><!--  \u0001")
    assertEquals("\"a\\\"b\\\\c\\nd\\re\\tf\\u003c/script>\\u003c!--\\u2028\\u2029\\u0001\"", q)
    // Inside the quotes only escaped quotes remain, and no raw line break.
    val inner = q.substring(1, q.length - 1)
    assertFalse(Regex("(?<!\\\\)\"").containsMatchIn(inner))
    assertFalse(inner.any { it == '\n' || it == '\r' || it == ' ' || it == ' ' || it == '<' })
  }

  @Test
  fun unicodeTextPassesThrough() {
    assertEquals("\"Réunion 日本 🎉\"", ShellPage.jsString("Réunion 日本 🎉"))
  }

  @Test
  fun onlyAPlainChannelNameIsAccepted() {
    for (bad in listOf("", "bos.Slots", "a;alert(1)", "1x", "bos Slots", "x[0]")) {
      assertTrue(bad, runCatching { ShellPage.deliverScript(bad, "{}") }.isFailure)
    }
    assertTrue(runCatching { ShellPage.deliverScript("_bos1", "{}") }.isSuccess)
  }
}
