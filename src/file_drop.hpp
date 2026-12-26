#pragma once
#include <QDir>
#include <QDropEvent>
#include <QFileInfo>
#include <QMimeData>
#include <QStringList>
#include <QUrl>

namespace ted_file_drop {
// Opening a document does not transfer ownership of the file. In
// particular never report Move to a drag source (it may delete the file).
inline QStringList paths(const QDropEvent &event,bool regular){
    const auto *mime=event.mimeData();
    if(!mime||!mime->hasUrls()||!event.possibleActions().testFlag(Qt::CopyAction))return {};
    const auto urls=mime->urls();
    QStringList result;
    result.reserve(urls.size());
    for(auto url:urls){
        if(!url.isValid()||!url.isLocalFile()||url.hasQuery()||url.hasFragment())return {};
        // A file://localhost URI is local; an arbitrary authority is not.
        if(!url.host().isEmpty()){
            if(url.host().compare(QStringLiteral("localhost"),Qt::CaseInsensitive)!=0)return {};
            url.setHost(QString());
        }
        const auto path=url.toLocalFile();
        if(!path.startsWith(QChar('/'))||path.contains(QChar(0)))return {};
        if(regular&&!QFileInfo(path).isFile())return {};
        result.append(path);
    }
    return result;
}
inline void finish(QDropEvent &event,bool opened){
    event.setDropAction(opened?Qt::CopyAction:Qt::IgnoreAction);
    if(opened)event.accept();else event.ignore();
}
}
