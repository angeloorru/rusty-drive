#include "qt_wrap.h"

#include <QtGui/QAction>
#include <QtGui/QStyleHints>

// ---- QApplication wrappers ----

QApplication *qapp_new() {
    static int argc = 1;
    static char name[] = "proton-drive-gui";
    static char *argv[] = {name, nullptr};
    // Explicit names so Qt's state/config machinery uses sane paths
    // (otherwise artifacts like "<app>staterc" appear with default names).
    QCoreApplication::setOrganizationName(QStringLiteral("rustproton"));
    QCoreApplication::setApplicationName(QStringLiteral("proton-drive-gui"));
    auto *app = new QApplication(argc, argv);
    // Default icon for all top-level windows (task switchers etc.).
    app->setWindowIcon(QIcon(QStringLiteral(":/icons/Logo.png")));
    return app;
}

int qapp_exec(QApplication *app) { return app->exec(); }

void qapp_process_events(QApplication *app) { app->processEvents(); }

void qapp_set_quit_on_last_window_closed(bool quit) {
    QApplication::setQuitOnLastWindowClosed(quit);
}

void qapp_quit() { QApplication::quit(); }

// ---- Tray indicator ----

TrayIcon::TrayIcon()
    : tray_(new QSystemTrayIcon(nullptr)), menu_(new QMenu()),
      status_("inactive"), cbActivated_(nullptr), cbSyncNow_(nullptr),
      cbOpenFolder_(nullptr), cbShowWindow_(nullptr), cbQuit_(nullptr) {

    // Menu: Show window / Open synced folder / Sync now / Quit.
    QAction *showAct = menu_->addAction(QStringLiteral("Show window"));
    QObject::connect(showAct, &QAction::triggered, [this] {
        if (cbShowWindow_)
            cbShowWindow_();
    });
    QAction *folderAct = menu_->addAction(QStringLiteral("Open synced folder"));
    QObject::connect(folderAct, &QAction::triggered, [this] {
        if (cbOpenFolder_)
            cbOpenFolder_();
    });
    QAction *syncAct = menu_->addAction(QStringLiteral("Sync now"));
    QObject::connect(syncAct, &QAction::triggered, [this] {
        if (cbSyncNow_)
            cbSyncNow_();
    });
    menu_->addSeparator();
    QAction *quitAct = menu_->addAction(QStringLiteral("Quit"));
    QObject::connect(quitAct, &QAction::triggered, [this] {
        if (cbQuit_)
            cbQuit_();
    });

    tray_->setContextMenu(menu_);
    QObject::connect(tray_, &QSystemTrayIcon::activated,
                     [this](QSystemTrayIcon::ActivationReason reason) {
                         onActivated(reason);
                     });
    rebuildIcon();
}

TrayIcon::~TrayIcon() {
    delete tray_;
    delete menu_;
}

void TrayIcon::show() { tray_->show(); }

void TrayIcon::hide() { tray_->hide(); }

void TrayIcon::setTooltip(const QString &text) { tray_->setToolTip(text); }

void TrayIcon::setStatus(const QString &status) {
    if (status_ == status)
        return;
    status_ = status;
    rebuildIcon();
}

void TrayIcon::showMessage(const QString &title, const QString &body) {
    tray_->showMessage(title, body, QSystemTrayIcon::Information, 4000);
}

void TrayIcon::setCallbacks(void (*activated)(), void (*sync_now)(),
                            void (*open_folder)(), void (*show_window)(),
                            void (*quit)()) {
    cbActivated_ = activated;
    cbSyncNow_ = sync_now;
    cbOpenFolder_ = open_folder;
    cbShowWindow_ = show_window;
    cbQuit_ = quit;
}

void TrayIcon::onActivated(QSystemTrayIcon::ActivationReason reason) {
    // Left click shows the window; the menu handles the rest (right click).
    if (reason == QSystemTrayIcon::Trigger && cbActivated_)
        cbActivated_();
}

QIcon TrayIcon::makeIcon() {
    // Official Proton Drive notification icons (embedded qrc resources).
    // Status names mirror the upstream Windows app's AppIconStatus enum;
    // unknown statuses fall back to Inactive.
    static const QStringList kStatuses = {
        QStringLiteral("active"),       QStringLiteral("inactive"),
        QStringLiteral("paused"),       QStringLiteral("synchronized"),
        QStringLiteral("synchronizing"), QStringLiteral("warning"),
        QStringLiteral("error"),        QStringLiteral("offline"),
    };
    QString name = kStatuses.contains(status_) ? status_ : QStringLiteral("inactive");
    // Only Paused and Offline have dark-panel variants; the rest are
    // theme-neutral. Follow the system color scheme like upstream does
    // with its ThemeColorMode.
#if QT_VERSION >= QT_VERSION_CHECK(6, 5, 0)
    if ((name == QStringLiteral("paused") || name == QStringLiteral("offline")) &&
        QGuiApplication::styleHints()->colorScheme() == Qt::ColorScheme::Dark) {
        name += QStringLiteral(".Dark");
    }
#endif
    // The icon files are PascalCase (e.g. "Inactive.ico"); statuses are
    // lowercase, so capitalize the first letter of the file stem.
    name[0] = name[0].toUpper();
    return QIcon(QStringLiteral(":/icons/notification/") + name + QStringLiteral(".ico"));
}

void TrayIcon::rebuildIcon() { tray_->setIcon(makeIcon()); }

// ---- Free-function wrappers ----

TrayIcon *tray_create() { return new TrayIcon(); }

void tray_destroy(TrayIcon *tray) { delete tray; }

void tray_show(TrayIcon *tray) { tray->show(); }

void tray_hide(TrayIcon *tray) { tray->hide(); }

void tray_set_tooltip(TrayIcon *tray, const QString &text) {
    tray->setTooltip(text);
}

void tray_set_status(TrayIcon *tray, const QString &status) {
    tray->setStatus(status);
}

void tray_show_message(TrayIcon *tray, const QString &title,
                       const QString &body) {
    tray->showMessage(title, body);
}

void traySetCallbacks(TrayIcon *tray, std::size_t activated,
                        std::size_t sync_now, std::size_t open_folder,
                        std::size_t show_window, std::size_t quit) {
    tray->setCallbacks(reinterpret_cast<void (*)()>(activated),
                       reinterpret_cast<void (*)()>(sync_now),
                       reinterpret_cast<void (*)()>(open_folder),
                       reinterpret_cast<void (*)()>(show_window),
                       reinterpret_cast<void (*)()>(quit));
}
