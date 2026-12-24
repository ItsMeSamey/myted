#pragma once
#include <QtWidgets>
#include "surface_palette.hpp"
#include <cmath>

// Match MyFM sharp menus while retaining the active platform style for
// all other controls except the explicitly named slim editor/history bars.
// QMenu and QScrollBar still own navigation, actions and input dispatch.
class SharpMenuStyle final:public QProxyStyle{
 static constexpr int pad=7,iconSize=16,iconGap=4,arrowWidth=12,checkWidth=15;
 static QPalette::ColorGroup menuGroup(const QStyleOption &o){
  return o.state&State_Enabled?o.palette.currentColorGroup():QPalette::Disabled;
 }
 static QColor menuSurface(const QStyleOption &o){
  // Popup menus can inherit a local chrome Window role; always start from
  // native application colors to avoid accumulating tints through submenus.
  return TedSurface::color(qApp->palette(),menuGroup(o),TedSurface::Region::Chrome);
 }
 static void menuFrame(const QStyleOption &o,QPainter *p){
  const auto edge=TedSurface::mix(menuSurface(o),o.palette.color(menuGroup(o),QPalette::WindowText),.13);
  p->save();p->setPen(edge);p->setBrush(Qt::NoBrush);p->drawRect(o.rect.adjusted(0,0,-1,-1));p->restore();
 }
 static bool menu(const QStyleOption*o,const QWidget*w){return qobject_cast<const QMenu*>(w)||qstyleoption_cast<const QStyleOptionMenuItem*>(o);}
 static int checkSpace(const QStyleOptionMenuItem&m){return m.menuHasCheckableItems?checkWidth:0;}
 static int iconSpace(const QStyleOptionMenuItem&m){return m.maxIconWidth>0||!m.icon.isNull()?iconSize+iconGap:0;}
 static QString label(const QStyleOptionMenuItem&m){return m.text.section('\t',0,0);}
 static QString shortcut(const QStyleOptionMenuItem&m){const auto tab=m.text.indexOf('\t');return tab<0?QString():m.text.mid(tab+1);}
 static QFont itemFont(const QStyleOptionMenuItem&m){auto f=m.font;if(m.menuItemType==QStyleOptionMenuItem::DefaultItem)f.setBold(true);return f;}
 static QFont keysFont(const QStyleOptionMenuItem&m,const QWidget*w){return w?w->font():m.font;}
 // Qt adds its final maximum shortcut width after per-row measurement.
 // Reserve the same gap/arrow column for every row, not a rolling width
 // which clips an earlier long title after a later shortcut is discovered.
 struct Columns{int arrows=0,keys=0;};
 static Columns columns(const QStyleOptionMenuItem&m,const QWidget*w,bool measure){
  Columns c;const QFontMetrics fm(keysFont(m,w),w);
  c.keys=qMax(m.reservedShortcutWidth,fm.horizontalAdvance(shortcut(m)));
  if(m.menuItemType==QStyleOptionMenuItem::SubMenu)c.arrows=arrowWidth;
  if(auto*menu=qobject_cast<const QMenu*>(w))for(auto*a:menu->actions()){
   if(!a->isVisible()||a->isSeparator())continue;
   if(a->menu())c.arrows=arrowWidth;
   if(!measure){if(c.arrows)break;continue;}
   const auto text=a->text();const int tab=text.indexOf('\t');
   const auto keys=tab>=0?text.mid(tab+1):a->shortcut().toString(QKeySequence::NativeText);
   c.keys=qMax(c.keys,fm.horizontalAdvance(keys));
  }
  return c;
 }
 static constexpr int keyGap=12;
 static bool editorTab(const QWidget*w){return w&&w->objectName()==QLatin1String("editorTabs")&&qobject_cast<const QTabBar*>(w);}
 static void tabShape(const QStyleOptionTab&t,QPainter*p){
  const auto group=t.palette.currentColorGroup();const bool selected=t.state&State_Selected,hover=t.state&State_MouseOver;
  const auto chrome=t.palette.color(group,QPalette::Window),accent=t.palette.color(group,QPalette::Highlight);
  const auto bg=selected?t.palette.color(group,QPalette::Base):hover?TedSurface::mix(chrome,accent,.12):chrome;
  p->fillRect(t.rect,bg);
  if(selected&&t.rect.height()>0)p->fillRect(QRect(t.rect.left(),t.rect.bottom()-qMin(2,t.rect.height())+1,t.rect.width(),qMin(2,t.rect.height())),accent);
 }
 static bool slimBar(const QWidget *w){
  if(!qobject_cast<const QScrollBar*>(w))return false;
  const auto &name=w->objectName();
  return name==QLatin1String("pixelVerticalScrollBar")||name==QLatin1String("pixelHorizontalScrollBar")||
         name==QLatin1String("historyVerticalScrollBar")||name==QLatin1String("historyHorizontalScrollBar")||
         name==QLatin1String("closedBuffersScrollBar")||name==QLatin1String("completionScrollBar");
 }
 static constexpr int barExtent=6,thumbMinimum=24;
 static QColor mix(QColor a,QColor b,qreal t){
  return QColor::fromRgbF(a.redF()+(b.redF()-a.redF())*t,a.greenF()+(b.greenF()-a.greenF())*t,a.blueF()+(b.blueF()-a.blueF())*t);
 }
 static qreal luminance(QColor c){
  auto linear=[](qreal v){return v<=.04045?v/12.92:std::pow((v+.055)/1.055,2.4);};
  return .2126*linear(c.redF())+.7152*linear(c.greenF())+.0722*linear(c.blueF());
 }
 static qreal contrast(QColor a,QColor b){auto x=luminance(a),y=luminance(b);return (qMax(x,y)+.05)/(qMin(x,y)+.05);}
 static void glossyThumb(QPainter *p,const QRect &r,const QStyleOptionSlider &s,bool hot){
  if(r.isEmpty())return;
  const QColor base=s.palette.color(QPalette::Base),text=s.palette.color(QPalette::Text);
  QColor thumb=s.palette.color(hot?QPalette::Highlight:QPalette::Mid);
  if(contrast(thumb,base)<1.5)thumb=mix(thumb,text,.5);
  if(contrast(thumb,base)<1.5)thumb=text;
  const QColor glossy=mix(thumb,text,.22);
  QLinearGradient g(r.topLeft(),s.orientation==Qt::Horizontal?QPointF(r.left(),r.y()+r.height()):QPointF(r.x()+r.width(),r.top()));
  g.setColorAt(0,contrast(glossy,base)>=1.5?glossy:thumb);g.setColorAt(.45,thumb);g.setColorAt(1,thumb);
  p->fillRect(r,g);
 }
 static QRect barRect(const QStyleOptionSlider &s,SubControl control){
  const bool horizontal=s.orientation==Qt::Horizontal;
  const int length=horizontal?s.rect.width():s.rect.height();
  if(length<=0)return {};
  const qint64 range=qint64(s.maximum)-s.minimum;
  const qint64 page=qMax(0,s.pageStep);
  int thumb=length;
  if(range>0){
   const int proportional=int(qint64(length)*page/(range+page));
   thumb=qBound(qMin(thumbMinimum,length),proportional,length);
  }
  const int position=QStyle::sliderPositionFromValue(s.minimum,s.maximum,s.sliderPosition,length-thumb,s.upsideDown);
  const auto part=[&](int start,int n){
   return horizontal?QRect(s.rect.x()+start,s.rect.y(),n,s.rect.height()):
                     QRect(s.rect.x(),s.rect.y()+start,s.rect.width(),n);
  };
  if(control==SC_ScrollBarGroove)return s.rect;
  if(control==SC_ScrollBarSlider)return part(position,thumb);
  if(control==SC_ScrollBarSubPage||control==SC_ScrollBarAddPage){
   const bool before=(control==SC_ScrollBarSubPage)!=s.upsideDown;
   return before?part(0,position):part(position+thumb,length-position-thumb);
  }
  return {};
 }
public:
 using QProxyStyle::QProxyStyle;
 QRect subControlRect(ComplexControl cc,const QStyleOptionComplex *o,SubControl sub,const QWidget *w=nullptr)const override{
  if(cc==CC_ScrollBar&&slimBar(w))
   if(const auto *s=qstyleoption_cast<const QStyleOptionSlider*>(o))return barRect(*s,sub);
  return QProxyStyle::subControlRect(cc,o,sub,w);
 }
 SubControl hitTestComplexControl(ComplexControl cc,const QStyleOptionComplex *o,const QPoint &pt,const QWidget *w=nullptr)const override{
  if(cc==CC_ScrollBar&&slimBar(w))
   if(const auto *s=qstyleoption_cast<const QStyleOptionSlider*>(o)){
    for(auto sub:{SC_ScrollBarSlider,SC_ScrollBarSubPage,SC_ScrollBarAddPage})
     if(barRect(*s,sub).contains(pt))return sub;
    return SC_None;
   }
  return QProxyStyle::hitTestComplexControl(cc,o,pt,w);
 }
 void drawComplexControl(ComplexControl cc,const QStyleOptionComplex *o,QPainter *p,const QWidget *w=nullptr)const override{
  if(cc==CC_ScrollBar&&slimBar(w))
   if(const auto *s=qstyleoption_cast<const QStyleOptionSlider*>(o)){
    p->fillRect(s->rect,s->palette.base());
    if(s->minimum<s->maximum){
     const bool hot=(s->activeSubControls&SC_ScrollBarSlider)&&(s->state&(State_MouseOver|State_Sunken));
     glossyThumb(p,barRect(*s,SC_ScrollBarSlider),*s,hot);
    }
    return;
   }
  QProxyStyle::drawComplexControl(cc,o,p,w);
 }
 int pixelMetric(PixelMetric metric,const QStyleOption*o=nullptr,const QWidget*w=nullptr)const override{
  if(slimBar(w)){if(metric==PM_ScrollBarExtent)return barExtent;if(metric==PM_ScrollBarSliderMin)return thumbMinimum;}
  if(menu(o,w)){if(metric==PM_MenuPanelWidth)return 1;if(metric==PM_MenuHMargin||metric==PM_MenuVMargin)return 0;if(metric==PM_SmallIconSize)return iconSize;}
  return QProxyStyle::pixelMetric(metric,o,w);
 }
 int styleHint(StyleHint hint,const QStyleOption*o=nullptr,const QWidget*w=nullptr,QStyleHintReturn*ret=nullptr)const override{
  if(menu(o,w)&&hint==SH_Menu_Mask)return 0;
  return QProxyStyle::styleHint(hint,o,w,ret);
 }
 QSize sizeFromContents(ContentsType type,const QStyleOption*o,const QSize&s,const QWidget*w=nullptr)const override{
  if(type==CT_ScrollBar&&slimBar(w))if(const auto *bar=qstyleoption_cast<const QStyleOptionSlider*>(o))
   return bar->orientation==Qt::Vertical?QSize(barExtent,s.height()):QSize(s.width(),barExtent);
  if(type==CT_MenuItem)if(const auto*m=qstyleoption_cast<const QStyleOptionMenuItem*>(o)){
   if(m->menuItemType==QStyleOptionMenuItem::Separator)return QSize(1,7);
   if(m->menuItemType==QStyleOptionMenuItem::Normal||m->menuItemType==QStyleOptionMenuItem::DefaultItem||m->menuItemType==QStyleOptionMenuItem::SubMenu){
    const QFontMetrics fm(itemFont(*m),w);const auto c=columns(*m,w,true);
    const int title=fm.size(Qt::TextSingleLine|Qt::TextShowMnemonic,label(*m)).width()+2;
    int width=2*pad+checkSpace(*m)+iconSpace(*m)+title+(c.keys?keyGap:0)+c.arrows;
    if(!qobject_cast<const QMenu*>(w))width+=c.keys;
    if(w&&w->screen()){
     const int screenWidth=w->screen()->availableGeometry().width()-2*pixelMetric(PM_MenuDesktopFrameWidth,o,w)-2;
     width=qMin(width,qMax(1,qMin(screenWidth,w->maximumWidth()-2)-c.keys));
    }
    return QSize(qMax(1,width),qMax(24,fm.height()+8));
   }
  }
  return QProxyStyle::sizeFromContents(type,o,s,w);
 }
 void drawPrimitive(PrimitiveElement element,const QStyleOption*o,QPainter*p,const QWidget*w=nullptr)const override{
  if(o&&element==PE_PanelMenuBar){p->fillRect(o->rect,o->palette.window());return;}
  if(o&&menu(o,w)){if(element==PE_PanelMenu){p->fillRect(o->rect,menuSurface(*o));menuFrame(*o,p);return;}if(element==PE_FrameMenu){menuFrame(*o,p);return;}}
  QProxyStyle::drawPrimitive(element,o,p,w);
 }
 void drawControl(ControlElement element,const QStyleOption*o,QPainter*p,const QWidget*w=nullptr)const override{
  if(editorTab(w)&&(element==CE_TabBarTab||element==CE_TabBarTabShape))if(auto*t=qstyleoption_cast<const QStyleOptionTab*>(o)){
   // Native Qt keeps tab geometry, drag, scrolling, focus/text and close
   // buttons. Only the editor tab shape follows Vow's flat accent line.
   tabShape(*t,p);if(element==CE_TabBarTab)QProxyStyle::drawControl(CE_TabBarTabLabel,o,p,w);return;
  }
  if(o&&element==CE_MenuBarEmptyArea){p->fillRect(o->rect,o->palette.window());return;}
  if(o&&element==CE_MenuEmptyArea&&menu(o,w)){p->fillRect(o->rect,menuSurface(*o));return;}
  if(element!=CE_MenuItem){QProxyStyle::drawControl(element,o,p,w);return;}
  auto*m=qstyleoption_cast<const QStyleOptionMenuItem*>(o);if(!m){QProxyStyle::drawControl(element,o,p,w);return;}
  const auto r=m->rect;const bool enabled=m->state&State_Enabled,selected=enabled&&(m->state&State_Selected);
  const auto group=menuGroup(*m);
  p->save();p->setClipRect(r,Qt::IntersectClip);p->fillRect(r,selected?TedSurface::mix(menuSurface(*m),m->palette.color(group,QPalette::Highlight),.32):menuSurface(*m));
  if(m->menuItemType==QStyleOptionMenuItem::Separator){auto line=m->palette.color(group,QPalette::Mid);line.setAlpha(120);p->setPen(line);p->drawLine(r.left()+pad,r.center().y(),r.right()-pad,r.center().y());p->restore();return;}
  if(m->menuItemType!=QStyleOptionMenuItem::Normal&&m->menuItemType!=QStyleOptionMenuItem::DefaultItem&&m->menuItemType!=QStyleOptionMenuItem::SubMenu){p->restore();QProxyStyle::drawControl(element,o,p,w);return;}
  const auto fg=m->palette.color(group,QPalette::WindowText);
  const auto vr=[&](QRect a){return visualRect(m->direction,r,a);};
  const int check=checkSpace(*m),icons=iconSpace(*m),cy=r.center().y(),left=r.left()+pad;
  if(m->checkType!=QStyleOptionMenuItem::NotCheckable){
   QRect box=vr(QRect(left,cy-5,11,11));p->setPen(fg);p->setBrush(Qt::NoBrush);p->drawRect(box.adjusted(0,0,-1,-1));
   if(m->checked){if(m->checkType==QStyleOptionMenuItem::Exclusive)p->fillRect(box.adjusted(3,3,-3,-3),fg);
    else{QPen pen(fg,1.5,Qt::SolidLine,Qt::SquareCap);p->setPen(pen);p->drawLine(box.left()+2,box.top()+5,box.left()+4,box.top()+7);p->drawLine(box.left()+4,box.top()+7,box.right()-1,box.top()+2);}}
  }
  if(!m->icon.isNull()){auto ir=vr(QRect(left+check,cy-iconSize/2,iconSize,iconSize));m->icon.paint(p,ir,Qt::AlignCenter,enabled?QIcon::Normal:QIcon::Disabled,m->checked?QIcon::On:QIcon::Off);}
  const auto f=itemFont(*m);p->setFont(f);p->setPen(fg);
  const auto keys=shortcut(*m);const auto c=columns(*m,w,false);
  const int right=r.right()-pad-c.arrows,leading=left+check+icons;
  const int available=qMax(0,right-leading+1);
  const int keyWidth=keys.isEmpty()?0:qMin(c.keys,qMax(0,available-keyGap-20));
  const int titleRoom=qMax(0,available-(keyWidth?keyWidth+keyGap:0));
  const auto titleRect=vr(QRect(leading,r.top(),titleRoom,r.height()));
  const int mnemonic=styleHint(SH_UnderlineShortcut,m,w)?Qt::TextShowMnemonic:Qt::TextHideMnemonic;
  const QFontMetrics fm(f,w);const bool rtl=m->direction==Qt::RightToLeft;
  p->drawText(titleRect,int(Qt::AlignAbsolute|(rtl?Qt::AlignRight:Qt::AlignLeft)|Qt::AlignVCenter|Qt::TextSingleLine)|mnemonic,
    fm.elidedText(label(*m),Qt::ElideRight,titleRoom,mnemonic));
  if(keyWidth){const auto k=vr(QRect(right-keyWidth+1,r.top(),keyWidth,r.height()));const auto kf=keysFont(*m,w);p->setFont(kf);
   p->drawText(k,Qt::AlignAbsolute|(rtl?Qt::AlignLeft:Qt::AlignRight)|Qt::AlignVCenter|Qt::TextSingleLine,QFontMetrics(kf,w).elidedText(keys,Qt::ElideLeft,keyWidth));}
  if(m->menuItemType==QStyleOptionMenuItem::SubMenu){const auto a=vr(QRect(r.right()-pad-arrowWidth+1,cy-4,arrowWidth,8));const int sign=m->direction==Qt::RightToLeft?-1:1;const int x=a.center().x();p->setPen(QPen(fg,1.2));p->drawLine(x-2*sign,cy-4,x+2*sign,cy);p->drawLine(x+2*sign,cy,x-2*sign,cy+4);}
  p->restore();
 }
};

