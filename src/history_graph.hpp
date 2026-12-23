#pragma once
#include "qt_bridge.hpp"
#include <array>
#include <charconv>
#include <QGlyphRun>
#include <QRawFont>
#include <limits>
#include <vector>
#include <cmath>
#include <functional>

// A history can contain tens of thousands of revisions. Keep compact graph
// records, not scene items, and paint only the portion of the graph exposed.
// Each edge is stored at its child row. A subtree's minimum parent row lets
// us skip hidden edges while retaining long branches crossing the viewport.
class HistoryGraph final : public QAbstractScrollArea {
    struct Node { int parent,lane; std::array<char,8> time; bool hasChild=false; };
    std::vector<Node> nodes;
    std::vector<int> minimumParent;
    size_t treeBase=0;
    QPointer<QObject> owner;
    quint64 epoch=0;
    int current=-1,saved=-1,lanes=0,lastRows=0,lastEdges=0,lastCrossing=0;
    int rowHeight=29,labelWidth=0;
    bool dark=true;
    struct Glyphs {QRawFont raw;std::array<quint32,128> index{};std::array<QPointF,128> advance{};bool ready=false;qreal baseline=0;};
    std::array<Glyphs,2> glyphs;
    quint64 imported=0,refreshes=0,paints=0;
    static constexpr int laneWidth=20,left=16,top=18;
    static constexpr int noParent=std::numeric_limits<int>::max();
    QPointF point(int i) const {return {qreal(left)+qreal(nodes[size_t(i)].lane)*laneWidth,qreal(top)+qreal(i)*rowHeight};}
    qreal labelX()const{return 18.+qreal(lanes)*laneWidth;}
    int labelBytes(int i,char *out)const{
        auto *end=std::to_chars(out,out+16,i).ptr;*end++=' ';*end++=' ';*end++=' ';
        const auto &time=nodes[size_t(i)].time;auto first=time.begin(),last=time.end();while(first!=last&&*first==' ')++first;while(first!=last&&last[-1]==' ')--last;end=std::copy(first,last,end);
        if(i==saved){constexpr char savedText[]="  saved";end=std::copy_n(savedText,7,end);}return int(end-out);
    }
    QString label(int i)const{char bytes[32];const int count=labelBytes(i,bytes);return QString::fromLatin1(bytes,count);}
    void prepareGlyphs(){
        QString ascii;ascii.reserve(95);for(int c=32;c<127;++c)ascii.append(QChar(c));
        for(int i=0;i<2;++i){auto &g=glyphs[i];auto f=font();f.setBold(i==1);const QFontMetricsF metrics(f);g.baseline=(metrics.ascent()-metrics.descent())/2;g.ready=false;
            // History labels are ASCII. Monospaced fonts need no per-row
            // shaping; other fonts and missing glyphs retain Qt's exact path.
            if(!QFontInfo(f).fixedPitch())continue;g.raw=QRawFont::fromFont(f);if(!g.raw.isValid())continue;
            const auto ids=g.raw.glyphIndexesForString(ascii);if(ids.size()!=95||std::any_of(ids.begin(),ids.end(),[](auto id){return id==0;}))continue;
            const auto moves=g.raw.advancesForGlyphIndexes(ids);if(moves.size()!=ids.size())continue;
            for(int c=32;c<127;++c){g.index[c]=ids[c-32];g.advance[c]=moves[c-32];}g.ready=true;
        }
    }
    QFont rowFont(int i)const{auto f=font();f.setBold(i==current);return f;}
    QRectF labelRect(int i,const QString& text,const QFont& f)const{
        const QFontMetricsF m(f);return {labelX(),point(i).y()-m.height()/2,m.horizontalAdvance(text),m.height()};
    }
    const QPainterPath &marker(int i)const{
        static const auto active=[] {QPainterPath p;p.moveTo(-5,-7);p.lineTo(6,0);p.lineTo(-5,7);p.closeSubpath();return p;}();
        static const auto regular=[] {QPainterPath p;p.addRoundedRect(QRectF(-4,-4,8,8),1.5,1.5);return p;}();
        return i==current?active:regular;
    }
    void addIntervals(size_t first){
        if(nodes.size()>treeBase){
            treeBase=1;while(treeBase<nodes.size())treeBase*=2;
            minimumParent.assign(treeBase*2,noParent);
            for(size_t i=0;i<nodes.size();++i)if(nodes[i].parent>=0)minimumParent[treeBase+i]=nodes[i].parent;
            for(size_t i=treeBase;i-->1;)minimumParent[i]=qMin(minimumParent[2*i],minimumParent[2*i+1]);
        }else for(size_t i=first;i<nodes.size();++i){
            if(nodes[i].parent<0)continue;
            size_t at=treeBase+i;minimumParent[at]=nodes[i].parent;
            for(at/=2;at;at/=2){int v=qMin(minimumParent[at*2],minimumParent[at*2+1]);if(minimumParent[at]==v)break;minimumParent[at]=v;}
        }
    }
    template<class Draw>void visitEdges(size_t node,size_t begin,size_t end,int first,int last,const Draw& draw)const{
        if(begin>=nodes.size()||end<=size_t(first)||minimumParent[node]>last)return;
        if(end-begin==1){draw(int(begin));return;}
        size_t mid=begin+(end-begin)/2;visitEdges(node*2,begin,mid,first,last,draw);visitEdges(node*2+1,mid,end,first,last,draw);
    }
    int limit(qreal n)const{return int(qBound(0.,std::ceil(n),qreal(std::numeric_limits<int>::max())));}
    void ranges(){
        auto *h=horizontalScrollBar(),*v=verticalScrollBar();
        const int w=viewport()->width(),height=viewport()->height();
        const qreal contentW=nodes.empty()?0:labelX()+labelWidth+8;
        const qreal contentH=nodes.empty()?0:point(int(nodes.size()-1)).y()+rowHeight/2.+8;
        h->setPageStep(w);v->setPageStep(height);h->setSingleStep(laneWidth);v->setSingleStep(rowHeight);
        h->setRange(0,limit(contentW-w));v->setRange(0,limit(contentH-height));
    }
    void revealCurrent(){if(current<0||size_t(current)>=nodes.size())return;
        auto p=point(current);auto *h=horizontalScrollBar(),*v=verticalScrollBar();
        const int x=h->value(),y=v->value();if(p.x()-8<x)h->setValue(limit(p.x()-8));else if(p.x()+8>x+viewport()->width())h->setValue(limit(p.x()+8-viewport()->width()));
        if(p.y()-rowHeight/2.<y)v->setValue(limit(p.y()-rowHeight/2.));else if(p.y()+rowHeight/2.>y+viewport()->height())v->setValue(limit(p.y()+rowHeight/2.-viewport()->height()));
    }
    void recalcFont(){
        const QFontMetrics metrics(font());rowHeight=qMax(29,metrics.height()+8);
        auto sample=QString::number(nodes.size())+QStringLiteral("   88:88:88  saved");auto bold=font();bold.setBold(true);
        labelWidth=qMax(metrics.horizontalAdvance(sample),QFontMetrics(bold).horizontalAdvance(sample))+8;
    }
protected:
    void resizeEvent(QResizeEvent* event)override{QAbstractScrollArea::resizeEvent(event);ranges();}
    void scrollContentsBy(int dx,int dy)override{viewport()->scroll(dx,dy);}
    void paintEvent(QPaintEvent* event)override{
        ++paints;lastRows=lastEdges=lastCrossing=0;
        QPainter p(viewport());p.setClipRegion(event->region());p.fillRect(event->rect(),palette().base());if(nodes.empty())return;
        const QPointF origin(horizontalScrollBar()->value(),verticalScrollBar()->value());const QRectF exposed=QRectF(event->rect()).translated(origin).adjusted(-2,-2,2,2);
        p.translate(-origin);p.setRenderHint(QPainter::Antialiasing);
        const int n=int(nodes.size());const int first=qBound(0,int(std::floor((exposed.top()-top)/rowHeight))-1,n-1),last=qBound(0,int(std::ceil((exposed.bottom()-top)/rowHeight))+1,n-1);
        p.setPen(QPen(QColor("#8293a5"),1.5));p.setBrush(Qt::NoBrush);
        QPainterPath path;
        if(treeBase)visitEdges(1,0,treeBase,first,last,[&](int i){const int parent=nodes[size_t(i)].parent;if(parent<0)return;const auto a=point(parent),b=point(i);
            if(qMin(a.x(),b.x())>exposed.right()||qMax(a.x(),b.x())<exposed.left()||a.y()>exposed.bottom()||b.y()<exposed.top())return;
            ++lastEdges;if(a.y()<exposed.top()&&b.y()>exposed.bottom())++lastCrossing;if(a.x()==b.x())p.drawLine(a,b);else{path.clear();path.moveTo(a);path.cubicTo(a.x(),b.y()-12,b.x(),a.y()+12,b.x(),b.y());p.drawPath(path);}
        });
        p.setPen(Qt::NoPen);const QBrush regular=palette().midlight(),active=QColor(dark?"#f3bd76":"#8a4c12");
        for(int i=first;i<=last;++i){++lastRows;auto pt=point(i);if(pt.x()+8>=exposed.left()&&pt.x()-8<=exposed.right()){
            p.setBrush(i==current?active:regular);p.translate(pt);p.drawPath(marker(i));p.translate(-pt);
        }}
        if(labelX()+labelWidth>=exposed.left()&&labelX()<=exposed.right()){
            p.setPen(palette().color(QPalette::Text));QGlyphRun runs[2];for(int i=0;i<2;++i)if(glyphs[i].ready)runs[i].setRawFont(glyphs[i].raw);
            std::array<quint32,32> ids;std::array<QPointF,32> offsets;char bytes[32];
            for(int i=first;i<=last;++i){const int style=i==current?1:0;const auto &g=glyphs[style];int count=labelBytes(i,bytes);bool safe=g.ready;QPointF advance;
                if(safe)for(int j=0;j<count;++j){const auto c=static_cast<unsigned char>(bytes[j]);if(c<32||c>=127){safe=false;break;}ids[j]=g.index[c];offsets[j]=advance;advance+=g.advance[c];}
                const auto baseline=QPointF(labelX(),point(i).y()+g.baseline);
                if(safe){runs[style].setRawData(ids.data(),offsets.data(),count);p.drawGlyphRun(baseline,runs[style]);}
                else{p.setFont(rowFont(i));p.drawText(baseline,QString::fromLatin1(bytes,count));}
            }
        }
    }
    void mouseDoubleClickEvent(QMouseEvent *e)override{if(e->button()==Qt::LeftButton){int i=hit(e->position());if(i>=0&&activate){activate(i);e->accept();return;}}QAbstractScrollArea::mouseDoubleClickEvent(e);}
public:
    explicit HistoryGraph(QWidget *parent=nullptr):QAbstractScrollArea(parent){setViewportMargins(0,0,0,0);viewport()->setAttribute(Qt::WA_OpaquePaintEvent);setFocusPolicy(Qt::StrongFocus);}
    std::function<void(int)> activate;
    void sync(QObject *source,quint64 generation,const void* history,const QFont& f,const QPalette& colors,bool isDark){
        const auto state=history_graph_state(history);const bool reset=owner!=source||epoch!=generation||state.count<nodes.size();const bool style=font()!=f||palette()!=colors||dark!=isDark;
        if(!reset&&!style&&state.count==nodes.size()&&current==state.current&&saved==state.saved)return;
        ++refreshes;const int oldCurrent=current;const bool appended=state.count!=nodes.size();
        if(reset){nodes.clear();minimumParent.clear();treeBase=0;lanes=0;owner=source;epoch=generation;}
        const auto first=nodes.size();std::array<HistoryGraphRow,256> batch;
        for(size_t start=first;start<state.count;){const size_t got=history_graph_rows(history,start,batch.data(),batch.size());if(!got)break;
            for(size_t j=0;j<got;++j){const auto& row=batch[j];int lane=0;if(row.parent>=0&&size_t(row.parent)<nodes.size()){
                auto& parent=nodes[size_t(row.parent)];if(!parent.hasChild){parent.hasChild=true;lane=parent.lane;}else lane=lanes++;
            }else lane=lanes++;Node entry{row.parent,lane,{}};std::copy_n(row.time,8,entry.time.begin());nodes.push_back(entry);++imported;}
            start+=got;
        }if(first!=nodes.size())addIntervals(first);
        current=state.current;saved=state.saved;dark=isDark;const bool fontChanged=font()!=f;if(fontChanged)setFont(f);if(palette()!=colors)setPalette(colors);
        if(reset||fontChanged)prepareGlyphs();
        if(reset||appended||style){recalcFont();ranges();}if(reset||current!=oldCurrent)revealCurrent();viewport()->update();
    }
    void clear(){std::vector<Node>().swap(nodes);std::vector<int>().swap(minimumParent);treeBase=0;owner.clear();current=saved=-1;lanes=0;ranges();}
    int hit(QPointF pos)const{if(nodes.empty())return -1;pos+=QPointF(horizontalScrollBar()->value(),verticalScrollBar()->value());
        const int i=qRound((pos.y()-top)/rowHeight);if(i<0||size_t(i)>=nodes.size())return -1;
        auto f=rowFont(i);if(labelRect(i,label(i),f).contains(pos)||marker(i).contains(pos-point(i)))return i;return -1;
    }
    size_t count()const{return nodes.size();}int activeRevision()const{return current;}int savedRevision()const{return saved;}
    quint64 rowsImported()const{return imported;}quint64 refreshCount()const{return refreshes;}quint64 paintCount()const{return paints;}int paintedRows()const{return lastRows;}int paintedEdges()const{return lastEdges;}int crossingEdges()const{return lastCrossing;}
    QPointF viewportPoint(int i)const{return point(i)-QPointF(horizontalScrollBar()->value(),verticalScrollBar()->value());}
    int parentRow(int i)const{return nodes[size_t(i)].parent;}
    QPointF worldPoint(int i)const{return point(i);}
    QString rowLabel(int i)const{return label(i);}
    qreal labelsLeft()const{return labelX();}
};
