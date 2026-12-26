mod canvas;
mod controls;
pub mod dialog;
mod icons;
pub mod popup_menu;
mod theme;
pub mod toast;

pub use canvas::Canvas;
pub use controls::{
    draw_action_button_shape, draw_bind_button_shape, draw_bind_button_shape_ex,
    draw_styled_button_shape, draw_subtle_button_shape, draw_text_line, draw_toggle_row_shapes,
    draw_toggle_row_shapes_with_track, draw_tooltip_overlay, measure_text_width,
    measure_wrapped_text_height, ButtonStyle,
};
pub(crate) use controls::DT_EDITCONTROL_FLAG;
pub use icons::{
    draw_chevron_down, draw_chevron_left, draw_chevron_right, draw_close_x, draw_icon_copy,
    draw_icon_error, draw_icon_folder, draw_icon_gear, draw_icon_grid, draw_icon_history,
    draw_icon_info, draw_icon_ocr, draw_icon_pencil, draw_icon_pin, draw_icon_plus,
    draw_icon_qr, draw_icon_refresh, draw_icon_search, draw_icon_success, draw_icon_update,
    draw_icon_warning, draw_icon_windows,
};
pub use popup_menu::{show_dark_popup_menu, PopupMenuItem};
pub use theme::{
    apply_dark_dwm_frame_colors, clear_window_app_user_model_id, color, create_ui_font,
    create_ui_font_underlined, enable_dark_menus_for_process, load_app_hicon, load_module_hicon,
    load_shared_app_hicon, load_shared_module_hicon, pt_in_rect,
    resolve_app_exe, resolve_editor_exe, resolve_viewer_exe, rgb,
    set_current_process_app_user_model_id, set_shell_link_app_user_model_id,
    set_window_app_user_model_id, set_window_app_user_model_relaunch, to_wide,
    ui_display_font_face, ui_font_face, unpack_lparam_coords, OwnedFont, COL_ACCENT,
    COL_ACCENT_HOVER, COL_BG, COL_BTN_BG, COL_BTN_BORDER, COL_BTN_BORDER_HOVER, COL_BTN_HOVER,
    COL_BTN_PRESS, COL_CANVAS_BG, COL_CAPTURE_BG, COL_CARD, COL_CARD_BORDER, COL_CARD_ROW_HOVER,
    COL_CHECKER_A, COL_CHECKER_B, COL_DANGER_BG, COL_DANGER_HOVER_ALPHA, COL_DANGER_TINT,
    COL_DIVIDER, COL_ERROR_TEXT, COL_HOVER_ALPHA, COL_IMAGE_BORDER, COL_MENU_BG, COL_MENU_BORDER,
    COL_OVERLAY_LIGHT, COL_PRESS_ALPHA, COL_PRIMARY_BG, COL_PRIMARY_HOVER, COL_PRIMARY_PRESS,
    COL_ROW_HOVER, COL_SEGMENT_ACTIVE, COL_SEGMENT_WELL, COL_SIDEBAR_BG, COL_SUCCESS_TEXT,
    COL_TEXT_DIM, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SECONDARY, COL_WARNING_TEXT,
};
