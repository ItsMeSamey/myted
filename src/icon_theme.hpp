#pragma once
#include <QtWidgets>
#include "system_palette.hpp"

// GTK-backed Qt on Wayland can return a valid but different icon theme,
// even when the user explicitly configured the KDE/Qt Icons.Theme. Respect
// that valid choice. Generic MyWM Qt also needs configured system colors.
class IconThemeFollower final : public QObject {
    QFileSystemWatcher watcher;
    QString lastConfigured;
    bool overridden=false,pending=false;
    struct Config {QString name;QStringList files,dirs;};
    static Config readConfig(const QStringList &roots){
        Config out;
        for(const auto &location:QStandardPaths::standardLocations(QStandardPaths::GenericConfigLocation)){
            const auto path=QDir(location).filePath("kdeglobals");
            if(QFileInfo(path).isFile())out.files.append(path);
            else {
                // Watch a directory only while the explicit file is absent,
                // including after an atomic deletion. Normally just the file
                // is watched; unrelated config writes do not wake the app.
                QDir parent(location);
                while(!parent.exists()&&parent.cdUp()){}
                if(parent.exists()&&!out.dirs.contains(parent.absolutePath()))
                    out.dirs.append(parent.absolutePath());
            }
            QSettings settings(path,QSettings::IniFormat);
            const auto name=settings.value("Icons/Theme").toString().trimmed();
            if(name.isEmpty())continue;
            if(name=="."||name==".."||name.contains('/')||name.contains('\\'))break;
            for(const auto &root:roots)if(QFileInfo(QDir(root).filePath(name+"/index.theme")).isFile()){
                out.name=name;break;
            }
            break; // An invalid explicit choice uses Qt's platform fallback.
        }
        return out;
    }
    void rearm(const QStringList &files,const QStringList &dirs){
        for(const auto &file:watcher.files())if(!files.contains(file))watcher.removePath(file);
        for(const auto &dir:watcher.directories())if(!dirs.contains(dir))watcher.removePath(dir);
        for(const auto &file:files)if(!watcher.files().contains(file))watcher.addPath(file);
        for(const auto &dir:dirs)if(!watcher.directories().contains(dir))watcher.addPath(dir);
    }
    void queueRefresh(){
        if(pending)return;
        pending=true;
        QMetaObject::invokeMethod(this,[this]{refresh();},Qt::QueuedConnection);
    }
    void refresh(){
        pending=false;
        const auto original=QIcon::themeSearchPaths();auto roots=original;
        for(const auto &root:QStandardPaths::locateAll(QStandardPaths::GenericDataLocation,"icons",QStandardPaths::LocateDirectory))
            if(!roots.contains(root))roots.append(root);
        if(!roots.contains("/usr/share/icons"))roots.append("/usr/share/icons");
        auto configured=readConfig(roots);
        const bool systemPalette=SystemPalette::apply();
        if(systemPalette&&(configured.name=="breeze"||configured.name=="breeze-dark")){
            const auto p=qApp->palette();
            const auto variant=p.color(QPalette::Window).lightness()<p.color(QPalette::WindowText).lightness()?QStringLiteral("breeze-dark"):QStringLiteral("breeze");
            for(const auto &root:roots)if(QFileInfo(QDir(root).filePath(variant+"/index.theme")).isFile()){configured.name=variant;break;}
        }
        rearm(configured.files,configured.dirs);
        // If a previously overridden choice is removed or replaced, first
        // ask Qt for its native theme again. Never override when it matches.
        if(overridden&&configured.name!=lastConfigured){
            QIcon::setThemeName(QString());overridden=false;
            // Qt can drop its resource/custom icon roots when returning to
            // the GTK platform name (observed on native Wayland). Preserve
            // the roots already admitted by this application on fallback too.
            if(roots!=QIcon::themeSearchPaths())QIcon::setThemeSearchPaths(roots);
        }
        lastConfigured=configured.name;
        if(!configured.name.isEmpty()&&QIcon::themeName()!=configured.name){
            // Clearing the previous theme can reset Qt's search path cache.
            if(roots!=QIcon::themeSearchPaths())QIcon::setThemeSearchPaths(roots);
            QIcon::setThemeName(configured.name);overridden=true;
        }
    }
protected:
    bool eventFilter(QObject *object,QEvent *event)override{
        if(event->type()==QEvent::ThemeChange)queueRefresh();
        return QObject::eventFilter(object,event);
    }
public:
    explicit IconThemeFollower(QObject *parent=nullptr):QObject(parent){
        connect(&watcher,&QFileSystemWatcher::fileChanged,this,[this]{queueRefresh();});
        connect(&watcher,&QFileSystemWatcher::directoryChanged,this,[this]{queueRefresh();});
        qApp->installEventFilter(this);
        refresh();
    }
};
