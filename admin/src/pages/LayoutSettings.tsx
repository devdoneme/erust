import type { ReactNode } from 'react';
import { ProCard } from '@ant-design/pro-components';
import { CheckOutlined } from '@ant-design/icons';
import { App, Button, ColorPicker, Divider, Select, Space, Switch, Tooltip, Typography } from 'antd';
import { message as text } from '../api';
import { DEFAULTS, useLayout, type Layout } from '../layout';

const COLORS: Record<string, string> = {
    '#1677ff': 'Xanh dương', '#f5222d': 'Đỏ', '#fa541c': 'Cam đỏ', '#faad14': 'Vàng cam', '#13c2c2': 'Xanh ngọc', '#52c41a': 'Xanh lá',
    '#2f54eb': 'Xanh đậm', '#722ed1': 'Tím',
};
const DARK = '#001529', LIGHT = '#ffffff', GREY = '#f0f2f5';

/** A small drawing of the page: its header, menu and content. */
const Picture = ({ header, menu, content = GREY }: { header?: string; menu?: string; content?: string }) => (
    <span style={{ display: 'flex', flexDirection: 'column', width: 52, height: 40, borderRadius: 4, overflow: 'hidden', background: content }}>
        {header && <span style={{ height: 10, background: header }} />}
        {menu && <span style={{ flex: 1, width: 16, background: menu }} />}
    </span>
);

function Choice<T extends string>({ label, value, options, onChange }: {
    label: string; value: T; options: { value: T; label: string; picture: ReactNode }[]; onChange: (v: T) => void;
}) {
    return (
        <>
            <Typography.Title level={5}>{label}</Typography.Title>
            <Space size={16} role="radiogroup" aria-label={label} style={{ marginBottom: 20 }}>
                {options.map((o) => (
                    <Tooltip key={o.value} title={o.label}>
                        <button type="button" role="radio" aria-checked={o.value === value} aria-label={o.label} onClick={() => onChange(o.value)}
                            style={{ position: 'relative', padding: 0, border: '1px solid rgba(128, 128, 128, 0.35)', borderRadius: 5, background: 'none', cursor: 'pointer', display: 'block' }}>
                            {o.picture}
                            {o.value === value && <CheckOutlined style={{ position: 'absolute', right: 6, bottom: 6, color: '#1677ff' }} />}
                        </button>
                    </Tooltip>
                ))}
            </Space>
        </>
    );
}

export default function LayoutSettings() {
    const { message } = App.useApp();
    const [now, change] = useLayout();
    const set = (part: Partial<Layout>) => { change(part).catch((e) => message.error(text(e))); };
    const line = (label: string, control: ReactNode) => (
        <div key={label} style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', minHeight: 40 }}><span>{label}</span>{control}</div>
    );
    const toggle = (label: string, name: keyof Layout, disabled = false, why?: string) => line(label, (
        <Tooltip title={disabled ? why : undefined}>
            <Switch checked={Boolean(now[name])} disabled={disabled} onChange={(on) => set({ [name]: on })} aria-label={label} />
        </Tooltip>
    ));
    return (
        <ProCard style={{ maxWidth: 480 }}>
            <Typography.Paragraph type="secondary">Đổi là thấy ngay và tự lưu theo tài khoản của bạn. Người khác không bị ảnh hưởng.</Typography.Paragraph>
            <Choice label="Kiểu trang" value={now.navTheme} onChange={(navTheme) => set({ navTheme })} options={[
                { value: 'light', label: 'Sáng', picture: <Picture header={LIGHT} menu={LIGHT} /> },
                { value: 'realDark', label: 'Tối', picture: <Picture header="#000000" menu="#1f1f1f" content="#303030" /> },
            ]} />
            <Typography.Title level={5}>Màu chủ đạo</Typography.Title>
            <Space wrap role="radiogroup" aria-label="Màu chủ đạo">
                {Object.entries(COLORS).map(([color, name]) => (
                    <Tooltip key={color} title={name}>
                        <button type="button" role="radio" aria-checked={now.colorPrimary === color} aria-label={name} onClick={() => set({ colorPrimary: color })}
                            style={{ width: 24, height: 24, padding: 0, border: 0, borderRadius: 3, background: color, color: '#fff', cursor: 'pointer' }}>
                            {now.colorPrimary === color && <CheckOutlined />}
                        </button>
                    </Tooltip>
                ))}
                <ColorPicker size="small" disabledAlpha value={now.colorPrimary} onChangeComplete={(c) => set({ colorPrimary: c.toHexString().slice(0, 7).toLowerCase() })} />
            </Space>
            <Divider />
            <Choice label="Vị trí menu" value={now.layout} onChange={(layout) => set({ layout, ...(layout !== 'mix' && { splitMenus: false }) })} options={[
                { value: 'side', label: 'Menu bên trái', picture: <Picture menu={DARK} /> },
                { value: 'top', label: 'Menu trên đầu', picture: <Picture header={DARK} /> },
                { value: 'mix', label: 'Đầu trang và menu bên trái', picture: <Picture header={DARK} menu={LIGHT} /> },
            ]} />
            <Choice label="Kiểu menu bên" value={now.siderMenuType} onChange={(siderMenuType) => set({ siderMenuType })} options={[
                { value: 'sub', label: 'Bấm để mở nhóm', picture: <Picture header={LIGHT} menu={DARK} /> },
                { value: 'group', label: 'Hiện sẵn các nhóm', picture: <Picture header={LIGHT} menu="#bfbfbf" /> },
            ]} />
            {line('Bề rộng nội dung', <Select size="small" value={now.layout === 'top' ? now.contentWidth : 'Fluid'} onChange={(contentWidth) => set({ contentWidth })} style={{ width: 140 }} aria-label="Bề rộng nội dung"
                options={[{ value: 'Fluid', label: 'Tràn màn hình' }, { value: 'Fixed', label: 'Cố định', disabled: now.layout !== 'top' }]} popupMatchSelectWidth={false} />)}
            {toggle('Ghim đầu trang', 'fixedHeader')}
            {toggle('Ghim menu bên', 'fixSiderbar', now.layout === 'top', 'Chỉ dùng khi có menu bên trái')}
            {toggle('Tách menu: nhóm trên đầu, mục bên trái', 'splitMenus', now.layout !== 'mix', 'Chỉ dùng với kiểu “Đầu trang và menu bên trái”')}
            <Divider />
            <Typography.Title level={5}>Các vùng hiển thị</Typography.Title>
            {toggle('Đầu trang', 'header')}
            {toggle('Chân trang', 'footer')}
            {toggle('Menu', 'menu')}
            {toggle('Tên cửa hàng trên menu', 'menuHeader')}
            <Divider />
            <Typography.Title level={5}>Khác</Typography.Title>
            {toggle('Chế độ cho người khó phân biệt màu', 'colorWeak')}
            <Button style={{ marginTop: 16 }} onClick={() => set(DEFAULTS)}>Về mặc định</Button>
        </ProCard>
    );
}
