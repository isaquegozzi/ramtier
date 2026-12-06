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
  property bool ready: false
  property bool destroying: false
  property int restartCount: 0

  property real ramUsedPct: 0
  property real ramUsedGib: 0
  property real ramTotalGib: 0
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
  property string compositorName: "-"
  property int learnedHighYield: 0
  property int learnedQuarantined: 0
  property string kernelName: ""
  property var findingsList: []
  property var ramHistory: []

  readonly property string ramtierBin: Quickshell.env("HOME") + "/.local/bin/ramtier"

  Commons.Translations {
    id: strings
    directory: Qt.resolvedUrl("i18n")
  }

  function close() {
    popupOpen = false
  }

  function plain(val) {
    return String(val || "").replace(/[<>]/g, "").slice(0, 140)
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
    root.zramSavedMib = Math.max(0, (Number(data.zram_net_saved_bytes) || 0) / mib)
    root.psiSome = Number(data.psi_some_avg10) || 0
    root.psiFull = Number(data.psi_full_avg10) || 0
    root.mglruOn = !!data.mglru_enabled
    root.damonAvail = !!data.damon_available
    root.rootlessScopes = Number(data.rootless_reclaim_scopes) || 0
    root.compositorName = plain(data.compositor || "-")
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
    if (Array.isArray(data.findings)) {
      var limit = Math.min(data.findings.length, 4)
      for (var i = 0; i < limit; i++) {
        var f = data.findings[i]
        if (f && typeof f === "object") {
          nextFindings.push({
            severity: plain(f.severity || "INFO"),
            title: plain(f.title || "")
          })
        }
      }
    }
    root.findingsList = nextFindings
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
      if (root.zramSavedMib >= 10) {
        return strings.t("barSaved").arg(Commons.I18n.formatNumber(Math.round(root.zramSavedMib), 0))
      }
      return strings.t("barPct").arg(Commons.I18n.formatNumber(Math.round(root.ramUsedPct), 0))
    }
    tooltipText: {
      if (!root.ready) return strings.t("tooltipLoading")
      return plain(
        strings.t("tooltip")
          .arg(Commons.I18n.formatNumber(Math.round(root.zramSavedMib), 0))
          .arg(Commons.I18n.formatNumber(root.zramRatio, 1))
          .arg(Commons.I18n.formatNumber(root.ramUsedPct, 0))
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

  PopupCard {
    id: popup
    anchorItem: root
    bar: root.bar
    owner: root
    open: root.popupOpen
    contentWidth: popup.fittedContentWidth(Style.space(340))
    contentHeight: popup.fittedContentHeight(contentColumn.implicitHeight)

    Column {
      id: contentColumn
      width: parent.width
      spacing: Style.space(6)

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: strings.t("title")
        color: Commons.Color.popups.text
        font.family: Style.font.family
        font.pixelSize: Style.font.subtitle
        font.bold: true
      }

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: root.kernelName
        visible: root.kernelName.length > 0
        color: Commons.Color.accent
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
      }

      Rectangle {
        width: parent.width
        height: 1
        color: Commons.Color.popups.text
        opacity: 0.14
      }

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: strings.t("ramLine")
          .arg(Commons.I18n.formatNumber(root.ramUsedPct, 1))
          .arg(Commons.I18n.formatNumber(root.ramUsedGib, 1))
          .arg(Commons.I18n.formatNumber(root.ramTotalGib, 1))
        color: Commons.Color.popups.text
        font.family: Style.font.family
        font.pixelSize: Style.font.body
      }

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: strings.t("zramLine")
          .arg(root.zramAlg)
          .arg(Commons.I18n.formatNumber(root.zramOrigMib, 0))
          .arg(Commons.I18n.formatNumber(root.zramUsedMib, 0))
          .arg(Commons.I18n.formatNumber(root.zramRatio, 2))
        color: Commons.Color.popups.text
        font.family: Style.font.family
        font.pixelSize: Style.font.body
      }

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: strings.t("zramSaved")
          .arg(Commons.I18n.formatNumber(root.zramSavedMib, 0))
          .arg(Commons.I18n.formatNumber(root.zramFragPct, 1))
        color: Commons.Color.accent
        font.family: Style.font.family
        font.pixelSize: Style.font.body
        font.bold: true
      }

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: strings.t("hugeLine").arg(Commons.I18n.formatNumber(root.zramHugeMib, 1))
        color: Commons.Color.popups.text
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
        opacity: 0.85
      }

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: strings.t("psiLine")
          .arg(Commons.I18n.formatNumber(root.psiSome, 1))
          .arg(Commons.I18n.formatNumber(root.psiFull, 1))
        color: root.psiSome >= 15.0 ? Commons.Color.urgent : Commons.Color.popups.text
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
      }

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: strings.t("subsystemsLine")
          .arg(root.mglruOn ? strings.t("yes") : strings.t("no"))
          .arg(root.damonAvail ? strings.t("avail") : strings.t("no"))
          .arg(Commons.I18n.formatNumber(root.rootlessScopes, 0))
        color: Commons.Color.popups.text
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
        opacity: 0.8
      }

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: strings.t("learnerLine")
          .arg(root.compositorName)
          .arg(Commons.I18n.formatNumber(root.learnedHighYield, 0))
          .arg(Commons.I18n.formatNumber(root.learnedQuarantined, 0))
        color: Commons.Color.popups.text
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
        opacity: 0.8
      }

      Text {
        width: parent.width
        visible: root.ramHistory.length > 1
        textFormat: Text.PlainText
        text: strings.t("historyLabel")
        color: Commons.Color.popups.text
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
        opacity: 0.7
      }

      Row {
        width: parent.width
        height: Style.space(26)
        visible: root.ramHistory.length > 1
        spacing: 2

        Repeater {
          model: root.ramHistory
          Item {
            width: Math.max(4, Math.floor((contentColumn.width - 40) / 20))
            height: parent.height

            Rectangle {
              anchors.bottom: parent.bottom
              width: parent.width
              height: Math.max(2, Math.round(parent.height * (modelData / 100.0)))
              radius: 2
              color: modelData >= 85 ? Commons.Color.urgent : Commons.Color.accent
              opacity: 0.85
            }
          }
        }
      }

      Rectangle {
        width: parent.width
        height: 1
        color: Commons.Color.popups.text
        opacity: 0.14
      }

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: root.findingsList.length > 0
          ? strings.t("findingsHeader").arg(Commons.I18n.formatNumber(root.findingsList.length, 0))
          : strings.t("findingsNone")
        color: Commons.Color.popups.text
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
        font.bold: true
      }

      Repeater {
        model: root.findingsList
        Text {
          width: contentColumn.width
          wrapMode: Text.WordWrap
          textFormat: Text.PlainText
          text: "[" + modelData.severity + "] " + modelData.title
          color: modelData.severity === "HIGH" ? Commons.Color.urgent : Commons.Color.popups.text
          font.family: Style.font.family
          font.pixelSize: Style.font.caption
          opacity: 0.9
        }
      }

      Text {
        width: parent.width
        textFormat: Text.PlainText
        text: strings.t("footerHint")
        color: Commons.Color.popups.text
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
        opacity: 0.55
      }
    }
  }
}
