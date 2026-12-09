package com.eternights.jmbox

import android.os.Build
import android.os.Bundle
import android.view.View
import androidx.activity.enableEdgeToEdge
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.updatePadding

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)

    val content = findViewById<View>(android.R.id.content)
    val safeTypes = WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
    val layoutTypes = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      safeTypes or WindowInsetsCompat.Type.ime()
    } else {
      safeTypes
    }
    val originalPadding = Insets.of(
      content.paddingLeft, content.paddingTop, content.paddingRight, content.paddingBottom,
    )

    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val safe = insets.getInsets(layoutTypes)
      view.updatePadding(
        left = originalPadding.left + safe.left,
        top = originalPadding.top + safe.top,
        right = originalPadding.right + safe.right,
        bottom = originalPadding.bottom + safe.bottom,
      )

      // 把已由原生容器处理的区域清零，WebView 仍能收到后续的 inset 变化。
      WindowInsetsCompat.Builder(insets)
        .setInsets(layoutTypes, Insets.NONE)
        .setInsetsIgnoringVisibility(safeTypes, Insets.NONE)
        .setDisplayCutout(null)
        .build()
    }
    ViewCompat.requestApplyInsets(content)
  }
}
