// QtWidgets bridge used by the tray indicator applet. cxx-qt-lib 0.10 has
// no widget support, so QApplication/QSystemTrayIcon are wrapped here.
//
// No Q_OBJECT anywhere: connections use lambdas, and cxx-qt-build does not
// run moc over this header.
#pragma once

#include <cstddef>
#include <QtCore/QString>
#include <QtGui/QIcon>
#include <QtWidgets/QApplication>
#include <QtWidgets/QMenu>
#include <QtWidgets/QSystemTrayIcon>

// ---- QApplication wrappers (real QApplication type) ----

QApplication *qapp_new();
int qapp_exec(QApplication *app);
void qapp_process_events(QApplication *app);
void qapp_set_quit_on_last_window_closed(bool quit);
void qapp_quit();

// ---- Tray indicator ----

class TrayIcon;

// Free-function wrappers (the cxx bridge calls these; they delegate to
// TrayIcon methods).
TrayIcon *tray_create();
void tray_destroy(TrayIcon *tray);
void tray_show(TrayIcon *tray);
void tray_hide(TrayIcon *tray);
void tray_set_tooltip(TrayIcon *tray, const QString &text);
void tray_set_status(TrayIcon *tray, const QString &status);
void tray_show_message(TrayIcon *tray, const QString &title,
                       const QString &body);
void traySetCallbacks(TrayIcon *tray, std::size_t activated,
                        std::size_t sync_now, std::size_t open_folder,
                        std::size_t show_window, std::size_t quit);

class TrayIcon {
public:
    TrayIcon();
    ~TrayIcon();

    void show();
    void hide();
    void setTooltip(const QString &text);
    // "active" | "inactive" | "paused" | "synchronized" | "synchronizing" |
    // "warning" | "error" | "offline" (the upstream Windows app status
    // names; each maps to resources/icons/notification/<status>.ico).
    void setStatus(const QString &status);
    void showMessage(const QString &title, const QString &body);
    // callbacks (Rust function pointers; called on the Qt main thread):
    // activated, sync_now, open_folder, show_window, quit
    void setCallbacks(void (*activated)(), void (*sync_now)(),
                      void (*open_folder)(), void (*show_window)(),
                      void (*quit)());

private:
    QIcon makeIcon();
    void rebuildIcon();
    void onActivated(QSystemTrayIcon::ActivationReason reason);

    QSystemTrayIcon *tray_;
    QMenu *menu_;
    QString status_;
    void (*cbActivated_)();
    void (*cbSyncNow_)();
    void (*cbOpenFolder_)();
    void (*cbShowWindow_)();
    void (*cbQuit_)();
};
