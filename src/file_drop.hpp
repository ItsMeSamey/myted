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
inline bool hasUriList(const QMimeData *mime){
    return mime&&mime->hasFormat(QStringLiteral("text/uri-list"));
}
inline QStringList paths(const QDropEvent &event,bool regular){
    const auto *mime=event.mimeData();
    if(!hasUriList(mime)||!event.possibleActions().testFlag(Qt::CopyAction))return {};
    // The actual URI-list format is authoritative. Do not accept a
    // filtered QUrl list or fall through to text/plain on bad input.
    const auto raw=mime->data(QStringLiteral("text/uri-list"));
    QStringList result;
    for(auto line:raw.split('\n')){
        if(line.endsWith('\r'))line.chop(1);
        if(line.isEmpty()||line.startsWith('#'))continue;
        const auto wire=QString::fromUtf8(line);
        if(wire.toUtf8()!=line)return {};
        for(auto ch:wire)if(ch.isSpace()||ch.isNull()||ch.category()==QChar::Other_Control)return {};
        const QUrl url(wire,QUrl::StrictMode);
        if(!url.isValid()||!url.isLocalFile()||url.hasQuery()||url.hasFragment()||
           !url.userInfo().isEmpty()||url.port(-1)!=-1)return {};
        // Only a literal empty/localhost authority is a local URI.
        // Check the wire to reject empty userinfo and port delimiters too.
        auto path=wire.mid(wire.indexOf(':')+1);
        if(path.startsWith("//")){
            const auto end=path.indexOf('/',2);
            if(end<0)return {};
            const auto authority=path.mid(2,end-2);
            if(!authority.isEmpty()&&authority.compare(QStringLiteral("localhost"),Qt::CaseInsensitive)!=0)return {};
            path=path.mid(end);
        }
        if(!path.startsWith('/'))return {};
        // Qt's local-path conversion can replace undecodable bytes.
        // Decode the original path once; never open a different filename.
        const auto bytes=QByteArray::fromPercentEncoding(path.toUtf8());
        const auto exact=QString::fromUtf8(bytes);
        if(exact.toUtf8()!=bytes||exact.contains(QChar::Null))return {};
        if(regular&&!QFileInfo(exact).isFile())return {};
        result.append(exact);
    }
    return result;
}
inline void finish(QDropEvent &event,bool opened){
    event.setDropAction(opened?Qt::CopyAction:Qt::IgnoreAction);
    if(opened)event.accept();else event.ignore();
}
}
