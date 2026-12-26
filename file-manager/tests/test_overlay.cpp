// SPDX-License-Identifier: GPL-3.0-or-later
// Tests for the Dolphin overlay plugin: the pure state/icon mapping,
// the root prefix logic, and a full DBus round trip against a mock
// status service on a private session bus.

#include "proton_drive_overlay.h"

#include <QDBusConnection>
#include <QDBusMessage>
#include <QDBusMetaType>
#include <QMap>
#include <QProcess>
#include <QSignalSpy>
#include <QStandardPaths>
#include <QUrl>

#include <QtTest>

namespace {
const QString serviceName = QStringLiteral("io.github.angeloorru.rusty-drive");
const QString interfaceName = QStringLiteral("io.github.angeloorru.rustydrive.FmStatus");
const QString testRoot = QStringLiteral("/rdtest");
}

// Minimal stand-in for the app's FmStatus service, exported on the
// test's private bus.
class MockFmStatus : public QObject
{
    Q_OBJECT
    Q_CLASSINFO("D-Bus Interface", "io.github.angeloorru.rustydrive.FmStatus")

public:
    QStringList m_roots{testRoot};
    QString m_state = QStringLiteral("synced");

public Q_SLOTS:
    QStringList SyncRoots()
    {
        return m_roots;
    }

    QMap<QString, QString> StatusForPaths(const QStringList &paths)
    {
        QMap<QString, QString> states;
        for (const QString &path : paths) {
            states.insert(path, m_state);
        }
        return states;
    }
};

class ProtonDriveOverlayTest : public QObject
{
    Q_OBJECT

private Q_SLOTS:
    void emblemNameMapsAllStates();
    void emblemNameIsEmptyForUnknownStates();
    void pathUnderRootMatchesComponentPrefixes();
    void dbusRoundTrip();
};

void ProtonDriveOverlayTest::emblemNameMapsAllStates()
{
    QCOMPARE(ProtonDriveOverlay::emblemName(QStringLiteral("synced")),
             QStringLiteral("proton-drive-fm-synced"));
    QCOMPARE(ProtonDriveOverlay::emblemName(QStringLiteral("syncing")),
             QStringLiteral("proton-drive-fm-syncing"));
    QCOMPARE(ProtonDriveOverlay::emblemName(QStringLiteral("not-synced")),
             QStringLiteral("proton-drive-fm-not-synced"));
}

void ProtonDriveOverlayTest::emblemNameIsEmptyForUnknownStates()
{
    QVERIFY(ProtonDriveOverlay::emblemName(QStringLiteral("bogus")).isEmpty());
    QVERIFY(ProtonDriveOverlay::emblemName(QString()).isEmpty());
}

void ProtonDriveOverlayTest::pathUnderRootMatchesComponentPrefixes()
{
    const QString root = QStringLiteral("/home/ao/Drive");
    // The root itself and anything inside it match.
    QVERIFY(ProtonDriveOverlay::pathUnderRoot(root, root));
    QVERIFY(ProtonDriveOverlay::pathUnderRoot(root, QStringLiteral("/home/ao/Drive/a.txt")));
    QVERIFY(ProtonDriveOverlay::pathUnderRoot(root, QStringLiteral("/home/ao/Drive/sub/dir")));
    // Siblings and prefix lookalikes do not.
    QVERIFY(!ProtonDriveOverlay::pathUnderRoot(root, QStringLiteral("/home/ao/Drive2/a.txt")));
    QVERIFY(!ProtonDriveOverlay::pathUnderRoot(root, QStringLiteral("/home/ao/other")));
    QVERIFY(!ProtonDriveOverlay::pathUnderRoot(root, QStringLiteral("/home/ao")));
}

void ProtonDriveOverlayTest::dbusRoundTrip()
{
    if (QStandardPaths::findExecutable(QStringLiteral("dbus-daemon")).isEmpty()) {
        QSKIP("dbus-daemon not available");
    }
    QProcess daemon;
    daemon.start(QStringLiteral("dbus-daemon"),
                 {QStringLiteral("--session"), QStringLiteral("--print-address=1"), QStringLiteral("--nofork")});
    if (!daemon.waitForStarted(5000) || !daemon.waitForReadyRead(5000)) {
        QSKIP("cannot start a private dbus-daemon");
    }
    const QByteArray address = daemon.readLine().trimmed();
    if (address.isEmpty()) {
        daemon.terminate();
        daemon.waitForFinished(5000);
        QSKIP("dbus-daemon did not report an address");
    }
    qputenv("DBUS_SESSION_BUS_ADDRESS", address);

    // a{ss} replies have no built-in demarshaller on this Qt build;
    // the mock's return value needs it just as much as the plugin.
    qDBusRegisterMetaType<QMap<QString, QString>>();

    QDBusConnection bus = QDBusConnection::sessionBus();
    QVERIFY(bus.isConnected());
    MockFmStatus mock;
    QVERIFY(bus.registerService(serviceName));
    QVERIFY(bus.registerObject(QStringLiteral("/FmStatus"), &mock, QDBusConnection::ExportAllSlots));

    const QUrl file = QUrl::fromLocalFile(testRoot + QStringLiteral("/a.txt"));
    ProtonDriveOverlay plugin;

    // The plugin fetches the state asynchronously after construction.
    QTRY_COMPARE_WITH_TIMEOUT(plugin.getOverlays(file),
                              QStringList{QStringLiteral("proton-drive-fm-synced")}, 5000);

    // A StatusChanged signal on the bus must re-sync the cache and
    // push overlaysChanged for the paths Dolphin already asked about.
    QSignalSpy overlaysSpy(&plugin, &KOverlayIconPlugin::overlaysChanged);
    mock.m_state = QStringLiteral("syncing");
    QDBusMessage signal =
        QDBusMessage::createSignal(QStringLiteral("/FmStatus"), interfaceName, QStringLiteral("StatusChanged"));
    signal << testRoot << QStringLiteral("syncing");
    QVERIFY(bus.send(signal));

    QTRY_COMPARE_WITH_TIMEOUT(plugin.getOverlays(file),
                              QStringList{QStringLiteral("proton-drive-fm-syncing")}, 5000);
    QVERIFY(overlaysSpy.count() >= 1);

    bus.unregisterService(serviceName);
    daemon.terminate();
    daemon.waitForFinished(5000);
    qunsetenv("DBUS_SESSION_BUS_ADDRESS");
}

QTEST_GUILESS_MAIN(ProtonDriveOverlayTest)

#include "test_overlay.moc"
