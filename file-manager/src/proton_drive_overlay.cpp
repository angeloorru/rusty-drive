// SPDX-License-Identifier: GPL-3.0-or-later
// Dolphin overlay icon plugin: sync status emblems for the synced
// folder, fed by the app's DBus status service
// (io.github.angeloorru.rustydrive.FmStatus, see crates/app/src/service/fm.rs).
//
// getOverlays() runs on Dolphin's main thread and must not block, so
// all DBus traffic is asynchronous: misses trigger one refresh pass
// (SyncRoots + StatusForPaths), and the reply pushes overlaysChanged
// for everything seen in the meantime. StatusChanged and the service
// watcher keep the cache fresh while the app runs or restarts.

#include "proton_drive_overlay.h"

#include <QDBusConnection>
#include <QDBusConnectionInterface>
#include <QDBusMessage>
#include <QDBusMetaType>
#include <QDBusPendingCallWatcher>
#include <QDBusPendingReply>
#include <QDBusServiceWatcher>
#include <QMap>

#include <utility>

namespace {
const QString serviceName = QStringLiteral("io.github.angeloorru.rusty-drive");
const QString objectPath = QStringLiteral("/FmStatus");
const QString interfaceName = QStringLiteral("io.github.angeloorru.rustydrive.FmStatus");
// Upper bound for the seen-paths set between refreshes: only painted
// items are tracked, and only so overlaysChanged can update them.
constexpr int maxSeen = 4096;
}

QString ProtonDriveOverlay::emblemName(const QString &state)
{
    // The icons live in hicolor/emblems, see the install rules in
    // CMakeLists.txt.
    if (state == QLatin1String("synced")) {
        return QStringLiteral("proton-drive-fm-synced");
    }
    if (state == QLatin1String("syncing")) {
        return QStringLiteral("proton-drive-fm-syncing");
    }
    if (state == QLatin1String("not-synced")) {
        return QStringLiteral("proton-drive-fm-not-synced");
    }
    return QString();
}

bool ProtonDriveOverlay::pathUnderRoot(const QString &root, const QString &path)
{
    return path == root || path.startsWith(root + QLatin1Char('/'));
}

ProtonDriveOverlay::ProtonDriveOverlay(QObject *parent)
    : KOverlayIconPlugin(parent)
{
    // a{ss} replies have no built-in demarshaller on this Qt build.
    qDBusRegisterMetaType<QMap<QString, QString>>();
    m_watcher = new QDBusServiceWatcher(serviceName, QDBusConnection::sessionBus(),
                                        QDBusServiceWatcher::WatchForOwnerChange, this);
    connect(m_watcher, &QDBusServiceWatcher::serviceRegistered, this, [this] {
        m_serviceUp = true;
        refresh();
    });
    connect(m_watcher, &QDBusServiceWatcher::serviceUnregistered, this, [this] {
        m_serviceUp = false;
        m_roots.clear();
        m_state.clear();
        flushSeen();
    });
    QDBusConnection::sessionBus().connect(serviceName, objectPath, interfaceName,
                                          QStringLiteral("StatusChanged"), QStringLiteral("ss"),
                                          this, SLOT(onStatusChanged(QString, QString)));
    if (QDBusConnection::sessionBus().interface()->isServiceRegistered(serviceName)) {
        m_serviceUp = true;
        refresh();
    }
}

ProtonDriveOverlay::~ProtonDriveOverlay() = default;

QStringList ProtonDriveOverlay::getOverlays(const QUrl &item)
{
    const QString path = item.toLocalFile();
    if (path.isEmpty()) {
        return {};
    }
    if (m_seen.size() < maxSeen) {
        m_seen.insert(path);
    }
    if (!m_state.isEmpty() && underAnyRoot(path)) {
        return {emblemName(m_state)};
    }
    // Unknown yet (or outside every root): the refresh reply emits
    // overlaysChanged for everything seen, so a short gap without an
    // overlay is all the user notices.
    if (m_serviceUp) {
        refresh();
    }
    return {};
}

void ProtonDriveOverlay::onStatusChanged(const QString &path, const QString &state)
{
    Q_UNUSED(path)
    Q_UNUSED(state)
    // Phase 1 reports one global state, so any change invalidates the
    // whole cache; refresh() re-reads roots and state together (this
    // also covers pair changes, which reuse the same signal).
    if (m_serviceUp) {
        refresh();
    }
}

void ProtonDriveOverlay::refresh()
{
    if (m_refreshPending || !m_serviceUp) {
        return;
    }
    m_refreshPending = true;
    const auto call = [this](const QString &method, const QList<QVariant> &args) {
        QDBusMessage msg =
            QDBusMessage::createMethodCall(serviceName, objectPath, interfaceName, method);
        msg.setArguments(args);
        return QDBusConnection::sessionBus().asyncCall(msg);
    };
    QDBusPendingCallWatcher *rootsCall =
        new QDBusPendingCallWatcher(call(QStringLiteral("SyncRoots"), {}), this);
    connect(rootsCall, &QDBusPendingCallWatcher::finished, this,
            [this, call](QDBusPendingCallWatcher *watcher) {
                watcher->deleteLater();
                QDBusPendingReply<QStringList> reply = *watcher;
                if (reply.isError()) {
                    m_refreshPending = false;
                    return;
                }
                const QStringList roots = reply.value();
                if (roots.isEmpty()) {
                    applyRoots({});
                    applyState(QString());
                    m_refreshPending = false;
                    return;
                }
                QDBusPendingCallWatcher *stateCall = new QDBusPendingCallWatcher(
                    call(QStringLiteral("StatusForPaths"), {roots}), this);
                connect(stateCall, &QDBusPendingCallWatcher::finished, this,
                        [this, roots](QDBusPendingCallWatcher *watcher) {
                            watcher->deleteLater();
                            // QMap (not QHash): QtDBus only has a built-in
                            // marshaller for QMap<QString, QString> (a{ss}).
                            QDBusPendingReply<QMap<QString, QString>> reply = *watcher;
                            if (reply.isError()) {
                                m_refreshPending = false;
                                return;
                            }
                            applyRoots(roots);
                            applyState(reply.value().value(roots.constFirst()));
                            m_refreshPending = false;
                        });
            });
}

void ProtonDriveOverlay::applyRoots(const QStringList &roots)
{
    QSet<QString> set;
    set.reserve(roots.size());
    for (QString root : roots) {
        while (root.endsWith(QLatin1Char('/'))) {
            root.chop(1);
        }
        if (!root.isEmpty()) {
            set.insert(root);
        }
    }
    if (set != m_roots) {
        m_roots = set;
        flushSeen();
    }
}

void ProtonDriveOverlay::applyState(const QString &state)
{
    if (state == m_state) {
        return;
    }
    m_state = state;
    flushSeen();
}

void ProtonDriveOverlay::flushSeen()
{
    const QStringList overlays = m_state.isEmpty() ? QStringList() : QStringList{emblemName(m_state)};
    for (const QString &path : std::as_const(m_seen)) {
        const QStringList forPath = underAnyRoot(path) ? overlays : QStringList();
        Q_EMIT overlaysChanged(QUrl::fromLocalFile(path), forPath);
    }
    m_seen.clear();
}

bool ProtonDriveOverlay::underAnyRoot(const QString &path) const
{
    for (const QString &root : std::as_const(m_roots)) {
        if (pathUnderRoot(root, path)) {
            return true;
        }
    }
    return false;
}

#include "proton_drive_overlay.moc"
