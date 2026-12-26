// SPDX-License-Identifier: GPL-3.0-or-later
// Dolphin overlay icon plugin: sync status emblems for the synced
// folder, fed by the app's DBus status service.

#pragma once

#include <KOverlayIconPlugin>

#include <QSet>
#include <QString>
#include <QStringList>
#include <QUrl>

class QDBusServiceWatcher;

class ProtonDriveOverlay : public KOverlayIconPlugin
{
    Q_OBJECT
    // Dolphin instantiates overlay plugins with a plain QPluginLoader
    // and qobject_cast<KOverlayIconPlugin *>(instance()), so the root
    // component must be this class itself (no KPluginFactory wrapper).
    Q_PLUGIN_METADATA(IID "org.kde.overlayicon.proton-drive")

public:
    explicit ProtonDriveOverlay(QObject *parent = nullptr);
    ~ProtonDriveOverlay() override;

    QStringList getOverlays(const QUrl &item) override;

    /// DBus wire state to emblem icon name; empty for unknown states.
    static QString emblemName(const QString &state);
    /// True when path is root or inside it (component-aware, so
    /// "/a/drive2" is not inside "/a/drive").
    static bool pathUnderRoot(const QString &root, const QString &path);

private Q_SLOTS:
    void onStatusChanged(const QString &path, const QString &state);

private:
    void refresh();
    void applyRoots(const QStringList &roots);
    void applyState(const QString &state);
    void flushSeen();
    bool underAnyRoot(const QString &path) const;

    QSet<QString> m_roots;
    QString m_state;
    QSet<QString> m_seen;
    bool m_refreshPending = false;
    bool m_serviceUp = false;
    QDBusServiceWatcher *m_watcher = nullptr;
};
