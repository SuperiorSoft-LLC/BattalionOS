// SPDX-License-Identifier: MPL-2.0
package org.battalionos.os

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import org.json.JSONObject
import java.io.File

/**
 * DEV-INSTALL-1: an app package (`.bosapp`) handed to BattalionOS from outside: "Open with" from the Files app or a download,
 * the share sheet, or the picker behind Armory's "Install from file". Its bytes are copied into the OS home
 * (`<home>/packages-in/`, at most `armory.maxPackageBytes`), and only that path goes to the shell, which has the host check the
 * package and the person confirm (os_install_from_folder) before anything installs. Nothing here installs or trusts anything.
 */
object PackageIn {
  /** The folder under the OS home the copies go to (emptied of older copies on each new one). */
  const val DIR = "packages-in"
  /** armory.maxPackageBytes when os.json does not say (the Armory's own default). */
  const val DEFAULT_MAX_BYTES = 2L shl 30

  /** The content of a VIEW or SEND intent that can be a package, else null. */
  fun uriOf(i: Intent?): Uri? = when (i?.action) {
    Intent.ACTION_VIEW -> i.data?.takeIf { it.scheme == "content" || it.scheme == "file" }
    Intent.ACTION_SEND -> @Suppress("DEPRECATION") (i.getParcelableExtra<Uri>(Intent.EXTRA_STREAM))
    else -> null
  }

  /** The shell's event: `{ev: "package", path, name}` on success, `{ev: "package", error}` otherwise. */
  fun take(ctx: Context, uri: Uri): JSONObject {
    val ev = JSONObject().put("ev", "package")
    return try {
      val name = displayName(ctx, uri)
      if (!name.lowercase().endsWith(".bosapp")) return ev.put("error", "$name is not a BattalionOS app package (.bosapp)")
      val dir = File(PcNotices.home(ctx), DIR).apply { mkdirs() }
      dir.listFiles()?.forEach { it.delete() }
      val safe = name.replace(Regex("[^A-Za-z0-9._-]"), "_").trimStart('.').take(120).ifEmpty { "app.bosapp" }
      val out = File(dir, safe)
      val max = maxBytes(ctx)
      var total = 0L
      val input = ctx.contentResolver.openInputStream(uri) ?: return ev.put("error", "the file could not be opened")
      input.use { inp ->
        out.outputStream().use { o ->
          val buf = ByteArray(64 * 1024)
          while (true) {
            val n = inp.read(buf)
            if (n < 0) break
            total += n
            if (total > max) {
              o.close(); out.delete()
              return ev.put("error", "the package is larger than the limit of $max bytes (armory.maxPackageBytes)")
            }
            o.write(buf, 0, n)
          }
        }
      }
      ev.put("path", out.absolutePath).put("name", name)
    } catch (e: Exception) {
      ev.put("error", "the file could not be read: ${e.message ?: e.javaClass.simpleName}")
    }
  }

  private fun displayName(ctx: Context, uri: Uri): String {
    if (uri.scheme == "content") {
      ctx.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
        if (c.moveToFirst()) c.getString(0)?.let { return it }
      }
    }
    return uri.lastPathSegment?.substringAfterLast('/') ?: "app.bosapp"
  }

  private fun maxBytes(ctx: Context): Long = try {
    val os = JSONObject(File(PcNotices.home(ctx), "os.json").readText())
    os.optJSONObject("armory")?.optLong("maxPackageBytes", DEFAULT_MAX_BYTES) ?: DEFAULT_MAX_BYTES
  } catch (_: Exception) {
    DEFAULT_MAX_BYTES
  }
}
