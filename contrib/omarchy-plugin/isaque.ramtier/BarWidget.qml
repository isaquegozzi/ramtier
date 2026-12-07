import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui

BarWidget {
  id: root
  moduleName: "isaque.ramtier"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  property bool popupOpen: false
  property bool insightsExpanded: false
  property bool ready: false
  property bool destroying: false
  property int restartCount: 0

  property real ramUsedPct: 0
  property real ramUsedGib: 0
  property real ramTotalGib: 0
  property real ramAvailGib: 0
  property real cachedGib: 0
  property real swapUsedMib: 0
  property real swapTotalGib: 0

  property real zramSavedMib: 0
  property real zramOrigMib: 0
  property real zramUsedMib: 0
  property real zramRatio: 0
  property real zramFragPct: 0
  property real zramHugeMib: 0
  property string zramAlg: "-"

  property real psiSome: 0
  property real psiFull: 0
  property bool mglruOn: false
  property bool damonAvail: false
  property int rootlessScopes: 0
  property string compositorName: ""
  property int learnedHighYield: 0
  property int learnedQuarantined: 0
  property string kernelName: ""
  property var findingsList: []
  property int highFindingCount: 0
  property var topScopesList: []
  property var ramHistory: []

  // Non-overlapping proportions for the segmented tier bar (always sums to 1.0).
  readonly property real appsFrac: ramTotalGib > 0 ? Math.max(0, Math.min(1, ramUsedGib / ramTotalGib)) : 0
  readonly property real cacheFrac: ramTotalGib > 0 ? Math.max(0, Math.min(1 - appsFrac, cachedGib / ramTotalGib)) : 0
  readonly property real zramFrac: ramTotalGib > 0 ? Math.max(0, Math.min(0.35, (zramUsedMib / 1024.0) / ramTotalGib)) : 0
  readonly property real freeGib: Math.max(0, ramTotalGib - ramUsedGib - Math.min(cachedGib, Math.max(0, ramTotalGib - ramUsedGib)))

  // Harmonious theme-derived accents (softened from shell palette so they follow every Omarchy theme).
  readonly property color fg: Commons.Color.popups.text
  readonly property color mutedFg: Qt.rgba(fg.r, fg.g, fg.b, 0.62)
  readonly property color dimFg: Qt.rgba(fg.r, fg.g, fg.b, 0.42)
  readonly property color cardBg: Qt.rgba(fg.r, fg.g, fg.b, 0.045)
  readonly property color cardBorder: Qt.rgba(fg.r, fg.g, fg.b, 0.11)
  readonly property color trackBg: Qt.rgba(fg.r, fg.g, fg.b, 0.10)
  readonly property color accentCol: Commons.Color.accent
  readonly property color urgentCol: Commons.Color.urgent
  readonly property color cacheCol: "#e0af68"
  readonly property color zramCol: "#9ece6a"

  readonly property string ramtierBin: Quickshell.env("HOME") + "/.local/bin/ramtier"

  Commons.Translations {
    id: strings
    directory: Qt.resolvedUrl("i18n")
  }

  function close() {
    popupOpen = false
  }

  function plain(val) {
    return String(val || "").replace(/[<>]/g, "").slice(0, 120)
  }

  function fmtMem(mibVal) {
    if (mibVal >= 1024) {
      return Commons.I18n.formatNumber(mibVal / 1024.0, 1) + " GiB"
    }
    if (mibVal >= 10) {
      return Commons.I18n.formatNumber(mibVal, 0) + " MiB"
    }
    return Commons.I18n.formatNumber(mibVal, 1) + " MiB"
  }

  function shortTitle(id, fallback) {
    switch (id) {
      case "ZRAM_DISK_LRU_INVERSION": return "ZRAM + swapfile LRU inversion risk"
      case "ZRAM_RECOMP_UNUSED": return "2-stage ZRAM recompression unused"
      case "ZRAM_INCOMPRESSIBLE_PAGES": return "Incompressible huge_pages in ZRAM"
      case "ZRAM_FRAGMENTATION": return "High zsmalloc fragmentation"
      case "DAMON_AVAILABLE": return "Kernel DAMON available (inactive)"
      case "PROACTIVE_BG_SCOPES": return "Background scopes eligible for tiering"
      case "DOUBLE_COMPRESSION": return "ZRAM + Zswap double compression"
      default: return plain(fallback)
    }
  }

  function cleanScopeName(rawName) {
    var s = plain(rawName)
    s = s.replace(/\.scope$/, "").replace(/\.service$/, "")
    s = s.replace(/^app-/, "").replace(/^omarchy-/, "")
    s = s.replace(/-\d+$/, "")
    if (s.length > 22) s = s.slice(0, 21) + "…"
    return s
  }

  function ingestLine(line) {
    var raw = String(line || "")
    if (!raw || raw.length > 65536) return
    var data
    try { data = JSON.parse(raw) } catch (e) { return }
    if (!data || typeof data !== "object") return

    var gib = 1024 * 1024 * 1024
    var mib = 1024 * 1024

    root.kernelName = plain(data.kernel || "")
    root.ramUsedPct = Number(data.mem_used_pct) || 0
    root.ramUsedGib = (Number(data.mem_used) || 0) / gib
    root.ramTotalGib = (Number(data.mem_total) || 0) / gib
    root.ramAvailGib = (Number(data.mem_available) || 0) / gib
    root.cachedGib = (Number(data.cached_bytes) || 0) / gib
    root.swapUsedMib = (Number(data.swap_used) || 0) / mib
    root.swapTotalGib = (Number(data.swap_total) || 0) / gib
    root.zramSavedMib = Math.max(0, (Number(data.zram_net_saved_bytes) || 0) / mib)
    root.psiSome = Number(data.psi_some_avg10) || 0
    root.psiFull = Number(data.psi_full_avg10) || 0
    root.mglruOn = !!data.mglru_enabled
    root.damonAvail = !!data.damon_available
    root.rootlessScopes = Number(data.rootless_reclaim_scopes) || 0
    root.compositorName = plain(data.compositor || "")
    root.learnedHighYield = Number(data.learned_high_yield) || 0
    root.learnedQuarantined = Number(data.learned_incompressible) || 0

    if (Array.isArray(data.zram) && data.zram.length > 0) {
      var z = data.zram[0]
      root.zramAlg = plain(z.algorithm || "-")
      root.zramOrigMib = (Number(z.orig_data_size) || 0) / mib
      root.zramUsedMib = (Number(z.mem_used_total) || 0) / mib
      root.zramRatio = Number(z.compression_ratio) || 0
      root.zramFragPct = Number(z.fragmentation_pct) || 0
      root.zramHugeMib = (Number(z.huge_pages_bytes) || 0) / mib
    }

    var nextFindings = []
    var hiCount = 0
    if (Array.isArray(data.findings)) {
      var limit = Math.min(data.findings.length, 4)
      for (var i = 0; i < limit; i++) {
        var f = data.findings[i]
        if (f && typeof f === "object") {
          var sev = plain(f.severity || "INFO")
          if (sev === "HIGH") hiCount += 1
          nextFindings.push({
            severity: sev,
            title: shortTitle(plain(f.id || ""), f.title || "")
          })
        }
      }
    }
    root.findingsList = nextFindings
    root.highFindingCount = hiCount

    var nextScopes = []
    if (Array.isArray(data.top_scopes)) {
      var sLimit = Math.min(data.top_scopes.length, 3)
      for (var si = 0; si < sLimit; si++) {
        var sc = data.top_scopes[si]
        if (sc && typeof sc === "object") {
          nextScopes.push({
            label: cleanScopeName(sc.name || ""),
            focusState: plain(sc.state || "bg"),
            memMib: (Number(sc.mem_bytes) || 0) / mib,
            swapMib: (Number(sc.swap_bytes) || 0) / mib
          })
        }
      }
    }
    root.topScopesList = nextScopes

    var nextHist = root.ramHistory.slice(-19)
    nextHist.push(Math.max(2, Math.min(100, root.ramUsedPct)))
    root.ramHistory = nextHist
    root.ready = true
    root.restartCount = 0
  }

  Process {
    id: streamProc
    command: [root.ramtierBin, "stream", "--interval", "3"]
    running: true
    stdout: SplitParser {
      onRead: function(line) { root.ingestLine(line) }
    }
    onExited: function(code, status) {
      if (root.destroying) return
      root.restartCount += 1
      restartTimer.interval = Math.min(30000, 2000 * Math.pow(2, Math.min(4, root.restartCount)))
      restartTimer.restart()
    }
  }

  Timer {
    id: restartTimer
    repeat: false
    onTriggered: {
      if (!root.destroying && !streamProc.running) streamProc.running = true
    }
  }

  Component.onDestruction: {
    root.destroying = true
    restartTimer.stop()
    if (streamProc.running) streamProc.running = false
  }

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    active: root.psiSome >= 15.0
    text: {
      if (!root.ready) return "󰍛 --"
      if (root.zramSavedMib >= 16) {
        return strings.t("barSaved").arg(Commons.I18n.formatNumber(Math.round(root.zramSavedMib), 0))
      }
      return strings.t("barPct").arg(Commons.I18n.formatNumber(Math.round(root.ramUsedPct), 0))
    }
    tooltipText: {
      if (!root.ready) return strings.t("tooltipLoading")
      return plain(
        strings.t("tooltip")
          .arg(Commons.I18n.formatNumber(root.ramUsedPct, 0))
          .arg(Commons.I18n.formatNumber(Math.round(root.zramSavedMib), 0))
          .arg(Commons.I18n.formatNumber(root.zramRatio, 1))
          .arg(Commons.I18n.formatNumber(root.psiSome, 1))
      )
    }
    onPressed: function(mouseButton) {
      if (mouseButton === Qt.RightButton) {
        if (streamProc.running) streamProc.running = false
        streamProc.running = true
      } else {
        root.popupOpen = !root.popupOpen
      }
    }
  }

  component MetricRow: Item {
    property color dotColor: "transparent"
    property bool showDot: true
    property string labelText: ""
    property string subText: ""
    property string valueText: ""
    property color valueColor: root.fg
    property bool boldValue: false

    width: parent ? parent.width : 0
    height: Style.space(20)

    Row {
      anchors.left: parent.left
      anchors.verticalCenter: parent.verticalCenter
      spacing: Style.space(8)

      Rectangle {
        width: 7
        height: 7
        radius: 3.5
        anchors.verticalCenter: parent.verticalCenter
        color: showDot ? dotColor : "transparent"
      }

      Text {
        textFormat: Text.PlainText
        text: labelText
        color: showDot ? root.fg : root.mutedFg
        font.family: Style.font.family
        font.pixelSize: Style.font.body
        anchors.verticalCenter: parent.verticalCenter
      }

      Text {
        visible: subText.length > 0
        textFormat: Text.PlainText
        text: subText
        color: root.dimFg
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
        anchors.verticalCenter: parent.verticalCenter
      }
    }

    Text {
      anchors.right: parent.right
      anchors.verticalCenter: parent.verticalCenter
      textFormat: Text.PlainText
      text: valueText
      color: valueColor
      font.family: Style.font.family
      font.pixelSize: Style.font.body
      font.bold: boldValue
    }
  }

  component StatusChip: Rectangle {
    property string label: ""
    property bool activeChip: false
    property color chipDot: activeChip ? root.zramCol : root.dimFg

    height: Style.space(22)
    width: chipRow.implicitWidth + Style.space(14)
    radius: height / 2
    color: Qt.rgba(root.fg.r, root.fg.g, root.fg.b, activeChip ? 0.09 : 0.04)
    border.width: 1
    border.color: Qt.rgba(root.fg.r, root.fg.g, root.fg.b, activeChip ? 0.18 : 0.08)

    Row {
      id: chipRow
      anchors.centerIn: parent
      spacing: Style.space(5)

      Rectangle {
        width: 6
        height: 6
        radius: 3
        anchors.verticalCenter: parent.verticalCenter
        color: chipDot
      }

      Text {
        textFormat: Text.PlainText
        text: label
        color: activeChip ? root.fg : root.mutedFg
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
      }
    }
  }

  PopupCard {
    id: popup
    anchorItem: root
    bar: root.bar
    owner: root
    open: root.popupOpen
    contentWidth: popup.fittedContentWidth(Style.space(368))
    contentHeight: popup.fittedContentHeight(contentColumn.implicitHeight)

    Column {
      id: contentColumn
      width: parent.width
      spacing: Style.space(10)

      // ── 1. Clean Top Header ─────────────────────────────────────────
      Item {
        width: parent.width
        height: Style.space(22)

        Row {
          anchors.left: parent.left
          anchors.verticalCenter: parent.verticalCenter
          spacing: Style.space(6)

          Text {
            textFormat: Text.PlainText
            text: "󰍛"
            color: root.accentCol
            font.family: Style.font.family
            font.pixelSize: Style.font.subtitle
            anchors.verticalCenter: parent.verticalCenter
          }

          Text {
            textFormat: Text.PlainText
            text: strings.t("title")
            color: root.fg
            font.family: Style.font.family
            font.pixelSize: Style.font.subtitle
            font.bold: true
            anchors.verticalCenter: parent.verticalCenter
          }
        }

        Rectangle {
          anchors.right: parent.right
          anchors.verticalCenter: parent.verticalCenter
          height: Style.space(20)
          width: badgeText.implicitWidth + Style.space(14)
          radius: height / 2
          color: root.cardBg
          border.width: 1
          border.color: root.cardBorder

          Text {
            id: badgeText
            anchors.centerIn: parent
            textFormat: Text.PlainText
            text: root.zramAlg + (root.compositorName.length > 0 ? " · " + root.compositorName : "")
            color: root.mutedFg
            font.family: Style.font.family
            font.pixelSize: Style.font.caption
          }
        }
      }

      // ── 2. Hero Card: 3 KPI Tiles + Segmented Tier Bar ──────────────
      Rectangle {
        width: parent.width
        implicitHeight: heroCol.implicitHeight + Style.space(24)
        radius: 10
        color: root.cardBg
        border.width: 1
        border.color: root.cardBorder

        Column {
          id: heroCol
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.top: parent.top
          anchors.margins: Style.space(12)
          spacing: Style.space(12)

          Row {
            width: parent.width
            spacing: Style.space(8)

            // KPI 1: Memory %
            Column {
              width: (parent.width - Style.space(16)) / 3
              spacing: Style.space(2)

              Text {
                anchors.horizontalCenter: parent.horizontalCenter
                textFormat: Text.PlainText
                text: Commons.I18n.formatNumber(Math.round(root.ramUsedPct), 0) + "%"
                color: root.ramUsedPct >= 85 ? root.urgentCol : root.fg
                font.family: Style.font.family
                font.pixelSize: Style.font.title
                font.bold: true
              }
              Text {
                anchors.horizontalCenter: parent.horizontalCenter
                textFormat: Text.PlainText
                text: strings.t("kpiRam")
                color: root.mutedFg
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
              }
              Text {
                anchors.horizontalCenter: parent.horizontalCenter
                textFormat: Text.PlainText
                text: Commons.I18n.formatNumber(root.ramUsedGib, 1) + " / " + Commons.I18n.formatNumber(root.ramTotalGib, 1) + "G"
                color: root.dimFg
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
              }
            }

            // KPI 2: ZRAM Ratio & Saved
            Column {
              width: (parent.width - Style.space(16)) / 3
              spacing: Style.space(2)

              Text {
                anchors.horizontalCenter: parent.horizontalCenter
                textFormat: Text.PlainText
                text: root.zramRatio > 0 ? Commons.I18n.formatNumber(root.zramRatio, 2) + "×" : "—"
                color: root.zramCol
                font.family: Style.font.family
                font.pixelSize: Style.font.title
                font.bold: true
              }
              Text {
                anchors.horizontalCenter: parent.horizontalCenter
                textFormat: Text.PlainText
                text: strings.t("kpiZram")
                color: root.mutedFg
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
              }
              Text {
                anchors.horizontalCenter: parent.horizontalCenter
                textFormat: Text.PlainText
                text: strings.t("savedShort").arg(Commons.I18n.formatNumber(Math.round(root.zramSavedMib), 0))
                color: root.zramSavedMib >= 1 ? root.zramCol : root.dimFg
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
              }
            }

            // KPI 3: PSI Pressure
            Column {
              width: (parent.width - Style.space(16)) / 3
              spacing: Style.space(2)

              Text {
                anchors.horizontalCenter: parent.horizontalCenter
                textFormat: Text.PlainText
                text: Commons.I18n.formatNumber(root.psiSome, root.psiSome >= 10 ? 0 : 1) + "%"
                color: root.psiSome >= 15 ? root.urgentCol : root.fg
                font.family: Style.font.family
                font.pixelSize: Style.font.title
                font.bold: true
              }
              Text {
                anchors.horizontalCenter: parent.horizontalCenter
                textFormat: Text.PlainText
                text: strings.t("kpiPsi")
                color: root.mutedFg
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
              }
              Text {
                anchors.horizontalCenter: parent.horizontalCenter
                textFormat: Text.PlainText
                text: root.psiSome >= 15 ? strings.t("psiHigh") : (root.psiSome >= 2 ? strings.t("psiMild") : strings.t("psiCalm"))
                color: root.psiSome >= 15 ? root.urgentCol : root.dimFg
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
              }
            }
          }

          // Horizontal Segmented Memory Tier Bar
          Rectangle {
            width: parent.width
            height: 8
            radius: 4
            color: root.trackBg
            clip: true

            Row {
              anchors.fill: parent
              spacing: 2

              Rectangle {
                height: parent.height
                width: Math.max(0, Math.round(parent.width * Math.max(0, root.appsFrac - root.zramFrac)))
                radius: 3
                color: root.accentCol
              }

              Rectangle {
                height: parent.height
                visible: root.zramFrac > 0.002
                width: Math.max(4, Math.round(parent.width * root.zramFrac))
                radius: 3
                color: root.zramCol
              }

              Rectangle {
                height: parent.height
                visible: root.cacheFrac > 0.005
                width: Math.max(0, Math.round(parent.width * root.cacheFrac))
                radius: 3
                color: root.cacheCol
              }
            }
          }
        }
      }

      // ── 3. Tabular Memory Breakdown Card ────────────────────────────
      Rectangle {
        width: parent.width
        implicitHeight: tableCol.implicitHeight + Style.space(20)
        radius: 10
        color: root.cardBg
        border.width: 1
        border.color: root.cardBorder

        Column {
          id: tableCol
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.top: parent.top
          anchors.margins: Style.space(10)
          spacing: Style.space(4)

          MetricRow {
            dotColor: root.accentCol
            labelText: strings.t("rowApps")
            valueText: Commons.I18n.formatNumber(root.ramUsedGib, 1) + " GiB"
          }

          MetricRow {
            dotColor: root.cacheCol
            labelText: strings.t("rowCache")
            valueText: Commons.I18n.formatNumber(root.cachedGib, 1) + " GiB"
          }

          MetricRow {
            dotColor: root.trackBg
            labelText: strings.t("rowFree")
            valueText: root.fmtMem(root.freeGib * 1024.0)
          }

          MetricRow {
            showDot: false
            labelText: strings.t("rowTotal")
            valueText: Commons.I18n.formatNumber(root.ramTotalGib, 1) + " GiB"
            valueColor: root.mutedFg
          }

          Rectangle {
            width: parent.width
            height: 1
            color: root.cardBorder
          }

          MetricRow {
            dotColor: root.zramCol
            labelText: strings.t("rowZramOrig")
            subText: "→ " + root.fmtMem(root.zramUsedMib)
            valueText: root.fmtMem(root.zramOrigMib)
            valueColor: root.zramCol
            boldValue: true
          }

          MetricRow {
            dotColor: root.zramHugeMib >= 32 ? root.urgentCol : root.dimFg
            labelText: strings.t("rowHuge")
            valueText: root.fmtMem(root.zramHugeMib)
            valueColor: root.zramHugeMib >= 32 ? root.urgentCol : root.mutedFg
          }

          MetricRow {
            dotColor: root.dimFg
            labelText: strings.t("rowSwap")
            subText: strings.t("rowOf").arg(Commons.I18n.formatNumber(root.swapTotalGib, 1))
            valueText: root.fmtMem(root.swapUsedMib)
            valueColor: root.mutedFg
          }
        }
      }

      // ── 4. Engine Chips + Compact 60s Trend Card ────────────────────
      Rectangle {
        width: parent.width
        implicitHeight: engineCol.implicitHeight + Style.space(18)
        radius: 10
        color: root.cardBg
        border.width: 1
        border.color: root.cardBorder

        Column {
          id: engineCol
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.top: parent.top
          anchors.margins: Style.space(9)
          spacing: Style.space(8)

          Flow {
            width: parent.width
            spacing: Style.space(6)

            StatusChip {
              label: strings.t("chipMglru")
              activeChip: root.mglruOn
            }
            StatusChip {
              label: strings.t("chipDamon")
              activeChip: root.damonAvail
              chipDot: root.damonAvail ? root.accentCol : root.dimFg
            }
            StatusChip {
              label: strings.t("chipRootless").arg(Commons.I18n.formatNumber(root.rootlessScopes, 0))
              activeChip: root.rootlessScopes > 0
              chipDot: root.accentCol
            }
            StatusChip {
              label: strings.t("chipFrag").arg(Commons.I18n.formatNumber(root.zramFragPct, 1))
              activeChip: root.zramFragPct >= 8.0
              chipDot: root.zramFragPct >= 8.0 ? root.cacheCol : root.dimFg
            }
          }

          // Smooth subtle 60s trend strip (only shown once 2+ samples arrive)
          Column {
            width: parent.width
            visible: root.ramHistory.length > 1
            spacing: Style.space(4)

            Text {
              textFormat: Text.PlainText
              text: strings.t("historyLabel")
              color: root.dimFg
              font.family: Style.font.family
              font.pixelSize: Style.font.caption
            }

            Row {
              width: parent.width
              height: Style.space(22)
              spacing: 2

              Repeater {
                model: root.ramHistory
                Item {
                  width: Math.max(4, Math.floor((engineCol.width - 38) / 20))
                  height: parent.height

                  Rectangle {
                    anchors.bottom: parent.bottom
                    width: parent.width
                    height: Math.max(3, Math.round(parent.height * (modelData / 100.0)))
                    radius: 2
                    color: modelData >= 85 ? root.urgentCol : root.accentCol
                    opacity: 0.78
                  }
                }
              }
            }
          }
        }
      }

      // ── 5. Collapsible Audit Insights Accordion (1 calm row default) ─
      Rectangle {
        width: parent.width
        implicitHeight: insightsCol.implicitHeight + Style.space(16)
        radius: 10
        color: root.cardBg
        border.width: 1
        border.color: root.cardBorder

        Column {
          id: insightsCol
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.top: parent.top
          anchors.margins: Style.space(8)
          spacing: Style.space(6)

          Item {
            width: parent.width
            height: Style.space(22)

            Row {
              anchors.left: parent.left
              anchors.verticalCenter: parent.verticalCenter
              spacing: Style.space(7)

              Rectangle {
                width: 7
                height: 7
                radius: 3.5
                anchors.verticalCenter: parent.verticalCenter
                color: root.highFindingCount > 0 ? root.urgentCol : (root.findingsList.length > 0 ? root.cacheCol : root.zramCol)
              }

              Text {
                textFormat: Text.PlainText
                text: root.findingsList.length > 0 ? strings.t("insightsLabel") : strings.t("insightsAllGood")
                color: root.fg
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
                font.bold: true
                anchors.verticalCenter: parent.verticalCenter
              }
            }

            Row {
              anchors.right: parent.right
              anchors.verticalCenter: parent.verticalCenter
              spacing: Style.space(6)
              visible: root.findingsList.length > 0

              Text {
                visible: root.highFindingCount > 0
                textFormat: Text.PlainText
                text: strings.t("insightsHigh").arg(Commons.I18n.formatNumber(root.highFindingCount, 0))
                color: root.urgentCol
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
                anchors.verticalCenter: parent.verticalCenter
              }

              Text {
                textFormat: Text.PlainText
                text: root.insightsExpanded ? "▾" : "▸"
                color: root.mutedFg
                font.family: Style.font.family
                font.pixelSize: Style.font.body
                anchors.verticalCenter: parent.verticalCenter
              }
            }

            MouseArea {
              anchors.fill: parent
              cursorShape: Qt.PointingHandCursor
              onClicked: if (root.findingsList.length > 0) root.insightsExpanded = !root.insightsExpanded
            }
          }

          Repeater {
            model: root.insightsExpanded ? root.findingsList : []
            Row {
              width: insightsCol.width
              spacing: Style.space(7)

              Rectangle {
                width: 6
                height: 6
                radius: 3
                y: Style.space(5)
                color: modelData.severity === "HIGH" ? root.urgentCol : (modelData.severity === "MEDIUM" ? root.cacheCol : root.accentCol)
              }

              Text {
                width: insightsCol.width - Style.space(15)
                wrapMode: Text.WordWrap
                textFormat: Text.PlainText
                text: modelData.title
                color: root.mutedFg
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
              }
            }
          }
        }
      }

      // ── 6. Top 3 App Scopes Card (cgroup v2 app.slice) ──────────────
      Rectangle {
        width: parent.width
        visible: root.topScopesList.length > 0
        implicitHeight: scopesCol.implicitHeight + Style.space(18)
        radius: 10
        color: root.cardBg
        border.width: 1
        border.color: root.cardBorder

        Column {
          id: scopesCol
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.top: parent.top
          anchors.margins: Style.space(9)
          spacing: Style.space(4)

          Text {
            textFormat: Text.PlainText
            text: strings.t("topAppsHeader")
            color: root.dimFg
            font.family: Style.font.family
            font.pixelSize: Style.font.caption
            font.bold: true
          }

          Repeater {
            model: root.topScopesList
            MetricRow {
              dotColor: modelData.focusState === "focused" ? root.accentCol : (modelData.focusState === "visible" ? root.zramCol : root.dimFg)
              labelText: modelData.label
              subText: modelData.swapMib >= 1 ? ("+" + root.fmtMem(modelData.swapMib) + " swp") : ""
              valueText: root.fmtMem(modelData.memMib)
              valueColor: modelData.focusState === "focused" ? root.fg : root.mutedFg
            }
          }
        }
      }

      // ── 7. Clean 1-Click Action Pills ───────────────────────────────
      Row {
        width: parent.width
        spacing: Style.space(8)

        Rectangle {
          width: (parent.width - Style.space(8)) / 2
          height: Style.space(28)
          radius: 8
          color: repArea.containsMouse ? Qt.rgba(root.accentCol.r, root.accentCol.g, root.accentCol.b, 0.20) : root.cardBg
          border.width: 1
          border.color: repArea.containsMouse ? root.accentCol : root.cardBorder

          Text {
            anchors.centerIn: parent
            textFormat: Text.PlainText
            text: "󰄨  " + strings.t("btnReport")
            color: root.fg
            font.family: Style.font.family
            font.pixelSize: Style.font.caption
            font.bold: true
          }

          MouseArea {
            id: repArea
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: {
              root.bar.run("$HOME/.local/bin/ramtier report --out /tmp/ramtier-report.html && xdg-open /tmp/ramtier-report.html")
              root.popupOpen = false
            }
          }
        }

        Rectangle {
          width: (parent.width - Style.space(8)) / 2
          height: Style.space(28)
          radius: 8
          color: planArea.containsMouse ? Qt.rgba(root.zramCol.r, root.zramCol.g, root.zramCol.b, 0.20) : root.cardBg
          border.width: 1
          border.color: planArea.containsMouse ? root.zramCol : root.cardBorder

          Text {
            anchors.centerIn: parent
            textFormat: Text.PlainText
            text: "󰍉  " + strings.t("btnPlan")
            color: root.fg
            font.family: Style.font.family
            font.pixelSize: Style.font.caption
            font.bold: true
          }

          MouseArea {
            id: planArea
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: {
              root.bar.run("omarchy-notification-send 'RamTier' \"$($HOME/.local/bin/ramtier plan --dry-run | head -n 5)\"")
            }
          }
        }
      }
    }
  }
}
